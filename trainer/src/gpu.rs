//! Training on the GPU (Vulkan compute through wgpu, own WGSL kernels).
//!
//! Same network (with output buckets), loss, AdamW, learning rate schedule, initialisation and batch order as the CPU
//! trainer in `train.rs` (the reference); only the floating point summation order differs.
//!
//! Per batch the CPU (in a producer thread, several batches in parallel) turns positions into
//! feature indices and targets, and sorts the (feature, position) pairs by feature into segments of
//! at most `SEG` positions. The GPU then runs:
//!  1. `forward`: per position, both accumulators, the output, the loss and the gradient of the
//!     loss w.r.t. each accumulator value (`dacc`), plus the SCReLU activations (`sact`)
//!  2. `dense_partial` / `dense_reduce`: gradients of the output weights and biases (per output
//!     bucket) and of the hidden biases, summed over chunks of 256 positions, then over the
//!     chunks; the batch loss
//!  3. `sparse_partial` / `sparse_reduce`: input weight gradients, per feature the sum of `dacc` rows
//!     of the positions that have it, per segment, then over the segments of each feature
//!  4. `adamw`: the optimiser step on every parameter

use std::{fs, io::Write, path::Path, sync::mpsc, thread, time::Instant};

use cadabra::PackedPosition;
use rayon::prelude::*;

use crate::{network::*, train::{cut_data, load_data, target, Config}};

/// Positions per sparse gradient segment
const SEG: usize = 256;
/// Positions per dense gradient chunk (the batch size must be a multiple)
const CHUNK: usize = 256;
/// Batches prepared in parallel by the producer
const PREP_GROUP: usize = 12;

const COMMON: &str = "
const H: u32 = {H}u;
const B1: u32 = {B1}u;
const W2: u32 = {W2}u;
const B2: u32 = {B2}u;
const NB: u32 = {NB}u;
const D: u32 = NB * 2u * H;
const S: u32 = {S}u;
struct U { count: u32, nchunks: u32, slot: u32, nparams: u32, lr: f32, bc1: f32, bc2: f32, scale: f32, wd: f32, p0: u32, p1: u32, p2: u32 }
fn screlu(x: f32) -> f32 { let c = clamp(x, 0.0, 1.0); return c * c; }
";

const FORWARD: &str = "
@group(0) @binding(0) var<storage, read> params: array<f32>;
@group(0) @binding(1) var<storage, read> feats: array<u32>;
@group(0) @binding(2) var<storage, read> targets: array<f32>;
@group(0) @binding(3) var<storage, read_write> dacc: array<f32>;
@group(0) @binding(4) var<storage, read_write> sact: array<f32>;
@group(0) @binding(5) var<storage, read_write> dout: array<f32>;
@group(0) @binding(6) var<storage, read_write> lossb: array<f32>;
@group(0) @binding(7) var<storage, read> bkt: array<u32>;
var<workgroup> fu: array<u32, 32>;
var<workgroup> ft: array<u32, 32>;
var<workgroup> red: array<f32, 256>;
@compute @workgroup_size(256)
fn main(@builtin(workgroup_id) wg: vec3<u32>, @builtin(local_invocation_id) lid: vec3<u32>) {
    let b = wg.x;
    let t = lid.x;
    if (t < 32u) {
        fu[t] = feats[b * 64u + t];
        ft[t] = feats[b * 64u + 32u + t];
    }
    workgroupBarrier();
    let base = b * 2u * H;
    let wo = W2 + bkt[b] * 2u * H;
    var part = 0.0;
    for (var j = t; j < H; j += 256u) {
        var au = params[B1 + j];
        var at = au;
        for (var k = 0u; k < 32u; k++) {
            let f = fu[k];
            if (f == 0xFFFFFFFFu) { break; }
            au += params[f * H + j];
            at += params[ft[k] * H + j];
        }
        dacc[base + j] = au;
        dacc[base + H + j] = at;
        let su = screlu(au);
        let st = screlu(at);
        sact[base + j] = su;
        sact[base + H + j] = st;
        part += su * params[wo + j] + st * params[wo + H + j];
    }
    red[t] = part;
    workgroupBarrier();
    for (var s = 128u; s > 0u; s >>= 1u) {
        if (t < s) { red[t] += red[t + s]; }
        workgroupBarrier();
    }
    let out = red[0] + params[B2 + bkt[b]];
    let prob = 1.0 / (1.0 + exp(-out));
    let err = prob - targets[b];
    let d = 2.0 * err * prob * (1.0 - prob);
    for (var j = t; j < H; j += 256u) {
        let au = dacc[base + j];
        let at = dacc[base + H + j];
        dacc[base + j] = select(0.0, d * params[wo + j] * 2.0 * au, au > 0.0 && au < 1.0);
        dacc[base + H + j] = select(0.0, d * params[wo + H + j] * 2.0 * at, at > 0.0 && at < 1.0);
    }
    if (t == 0u) {
        dout[b] = d;
        lossb[b] = err * err;
    }
}
";

const DENSE_PARTIAL: &str = "
@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var<storage, read> dacc: array<f32>;
@group(0) @binding(2) var<storage, read> sact: array<f32>;
@group(0) @binding(3) var<storage, read> dout: array<f32>;
@group(0) @binding(4) var<storage, read> lossb: array<f32>;
@group(0) @binding(5) var<storage, read_write> partial: array<f32>;
@group(0) @binding(6) var<storage, read> bkt: array<u32>;
// Per chunk: output weight gradients per bucket (D), hidden bias gradients from each perspective
// (2H), output bias gradients per bucket (NB), loss (1)
@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let j = gid.x;
    let c = gid.y;
    let start = c * 256u;
    let end = min(start + 256u, u.count);
    if (j < 2u * H) {
        var sw: array<f32, NB>;
        var sb = 0.0;
        for (var b = start; b < end; b++) {
            let idx = b * 2u * H + j;
            sw[bkt[b]] += dout[b] * sact[idx];
            sb += dacc[idx];
        }
        for (var k = 0u; k < NB; k++) { partial[c * S + k * 2u * H + j] = sw[k]; }
        partial[c * S + D + j] = sb;
    }
    if (j == 0u) {
        var sd: array<f32, NB>;
        var sl = 0.0;
        for (var b = start; b < end; b++) {
            sd[bkt[b]] += dout[b];
            sl += lossb[b];
        }
        for (var k = 0u; k < NB; k++) { partial[c * S + D + 2u * H + k] = sd[k]; }
        partial[c * S + D + 2u * H + NB] = sl;
    }
}
";

const DENSE_REDUCE: &str = "
@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var<storage, read> partial: array<f32>;
@group(0) @binding(2) var<storage, read_write> grad: array<f32>;
@group(0) @binding(3) var<storage, read_write> loss_acc: array<f32>;
@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i < D) {
        var s = 0.0;
        for (var c = 0u; c < u.nchunks; c++) { s += partial[c * S + i]; }
        grad[W2 + i] = s;
    } else if (i < D + H) {
        let j = i - D;
        var s = 0.0;
        for (var c = 0u; c < u.nchunks; c++) { s += partial[c * S + D + j] + partial[c * S + D + H + j]; }
        grad[B1 + j] = s;
    } else if (i < D + H + NB) {
        let k = i - D - H;
        var s = 0.0;
        for (var c = 0u; c < u.nchunks; c++) { s += partial[c * S + D + 2u * H + k]; }
        grad[B2 + k] = s;
    } else if (i == D + H + NB) {
        var l = 0.0;
        for (var c = 0u; c < u.nchunks; c++) { l += partial[c * S + D + 2u * H + NB]; }
        loss_acc[u.slot] = l;
    }
}
";

const SPARSE_PARTIAL: &str = "
@group(0) @binding(0) var<storage, read> items: array<u32>;
@group(0) @binding(1) var<storage, read> entries: array<u32>;
@group(0) @binding(2) var<storage, read> dacc: array<f32>;
@group(0) @binding(3) var<storage, read_write> pw1: array<f32>;
@compute @workgroup_size(256)
fn main(@builtin(workgroup_id) wg: vec3<u32>, @builtin(local_invocation_id) lid: vec3<u32>) {
    let i = wg.x;
    let start = items[2u * i];
    let end = items[2u * i + 1u];
    for (var j = lid.x; j < H; j += 256u) {
        var s = 0.0;
        for (var x = start; x < end; x++) { s += dacc[entries[x] * H + j]; }
        pw1[i * H + j] = s;
    }
}
";

const SPARSE_REDUCE: &str = "
@group(0) @binding(0) var<storage, read> feat_items: array<u32>;
@group(0) @binding(1) var<storage, read> pw1: array<f32>;
@group(0) @binding(2) var<storage, read_write> grad: array<f32>;
@compute @workgroup_size(256)
fn main(@builtin(workgroup_id) wg: vec3<u32>, @builtin(local_invocation_id) lid: vec3<u32>) {
    let f = wg.x;
    let first = feat_items[f];
    let last = feat_items[f + 1u];
    for (var j = lid.x; j < H; j += 256u) {
        var s = 0.0;
        for (var it = first; it < last; it++) { s += pw1[it * H + j]; }
        grad[f * H + j] = s;
    }
}
";

const ADAMW: &str = "
@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var<storage, read_write> params: array<f32>;
@group(0) @binding(2) var<storage, read_write> m: array<f32>;
@group(0) @binding(3) var<storage, read_write> v: array<f32>;
@group(0) @binding(4) var<storage, read> grad: array<f32>;
@compute @workgroup_size(256)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let i = gid.x;
    if (i >= u.nparams) { return; }
    let g = grad[i] * u.scale;
    let mi = 0.9 * m[i] + (1.0 - 0.9) * g;
    let vi = 0.999 * v[i] + (1.0 - 0.999) * g * g;
    m[i] = mi;
    v[i] = vi;
    let update = (mi / u.bc1) / (sqrt(vi / u.bc2) + 1e-8);
    params[i] = clamp(params[i] * (1.0 - u.lr * u.wd) - u.lr * update, -{CLIP}, {CLIP});
}
";

#[repr(C)]
#[derive(Clone, Copy, Default, bytemuck::Pod, bytemuck::Zeroable)]
struct Uniforms {
    count: u32,
    nchunks: u32,
    slot: u32,
    nparams: u32,
    lr: f32,
    bc1: f32,
    bc2: f32,
    scale: f32,
    wd: f32,
    _pad: [u32; 3],
}

/// One batch, prepared on the CPU
pub struct Prepared {
    count: usize,
    /// Per position 32 feature indices of the side to move, then 32 of the other side (u32::MAX = none)
    feats: Vec<u32>,
    targets: Vec<f32>,
    /// Output bucket per position
    buckets: Vec<u32>,
    /// Per segment (start, end) into `entries`
    items: Vec<u32>,
    /// Rows of `dacc` (position * 2 + perspective), sorted by feature
    entries: Vec<u32>,
    /// Per feature the first segment (inputs + 1 values)
    feat_items: Vec<u32>,
}

pub fn prepare(positions: &[PackedPosition], wdl: f32, buckets: usize, kings: &KingLayout, sparse: bool) -> Prepared {
    let n = positions.len();
    let inputs = kings.inputs();
    let mut feats = vec![u32::MAX; n * 64];
    let mut targets = Vec::with_capacity(n);
    let mut bkts = Vec::with_capacity(n);
    let mut counts = vec![0u32; inputs + 1];
    for (b, p) in positions.iter().enumerate() {
        let (mut us, mut them) = ([0u16; 32], [0u16; 32]);
        let k = features(p, kings, &mut us, &mut them);
        for i in 0..k {
            feats[b * 64 + i] = us[i] as u32;
            feats[b * 64 + 32 + i] = them[i] as u32;
            counts[us[i] as usize] += 1;
            counts[them[i] as usize] += 1;
        }
        targets.push(target(p, wdl));
        bkts.push(bucket(k, buckets) as u32);
    }
    let (mut items, mut entries, mut feat_items) = (Vec::new(), Vec::new(), Vec::new());
    if sparse {
        // Counting sort of the (feature, row) pairs by feature
        let mut start = vec![0u32; inputs + 1];
        for f in 0..inputs {
            start[f + 1] = start[f] + counts[f];
        }
        entries = vec![0u32; start[inputs] as usize];
        let mut fill = start.clone();
        for b in 0..n {
            for i in 0..32 {
                let f = feats[b * 64 + i];
                if f == u32::MAX {
                    break
                }
                entries[fill[f as usize] as usize] = 2 * b as u32;
                fill[f as usize] += 1;
                let g = feats[b * 64 + 32 + i];
                entries[fill[g as usize] as usize] = 2 * b as u32 + 1;
                fill[g as usize] += 1;
            }
        }
        feat_items.reserve(inputs + 1);
        for f in 0..inputs {
            feat_items.push((items.len() / 2) as u32);
            let (mut s, e) = (start[f] as usize, start[f + 1] as usize);
            while s < e {
                items.push(s as u32);
                items.push((s + SEG).min(e) as u32);
                s += SEG;
            }
        }
        feat_items.push((items.len() / 2) as u32);
    }
    Prepared { count: n, feats, targets, buckets: bkts, items, entries, feat_items }
}

struct Kernel {
    pipeline: wgpu::ComputePipeline,
    bind_group: wgpu::BindGroup,
}

pub struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    pub name: String,
    hidden: usize,
    buckets: usize,
    kings: KingLayout,
    nparams: usize,
    uniforms: wgpu::Buffer,
    params: wgpu::Buffer,
    grad: wgpu::Buffer,
    feats: wgpu::Buffer,
    targets: wgpu::Buffer,
    bkt: wgpu::Buffer,
    items: wgpu::Buffer,
    entries: wgpu::Buffer,
    feat_items: wgpu::Buffer,
    loss_acc: wgpu::Buffer,
    kernels: [Kernel; 6],
}

impl Gpu {
    pub fn new(net: &Network, batch: usize, loss_slots: usize) -> Self {
        assert!(batch % CHUNK == 0, "the batch size must be a multiple of {CHUNK} on the GPU");
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = wgpu::Backends::VULKAN;
        let instance = wgpu::Instance::new(desc);
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        })).expect("no Vulkan GPU found");
        let info = adapter.get_info();
        assert!(info.device_type != wgpu::DeviceType::Cpu, "only a software Vulkan device found ({})", info.name);
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_limits: adapter.limits(),
            ..Default::default()
        })).expect("cannot open the GPU");

        let h = net.hidden;
        let nparams = net.params.len();
        let max_entries = batch * 64;
        let inputs = net.kings.inputs();
        let max_items = max_entries / SEG + inputs;
        let nchunks = batch / CHUNK;
        let nb = net.buckets;
        let stride = nb * 2 * h + 2 * h + nb + 1;
        assert!(max_items <= 65535 && batch <= 65535, "batch too large for one dispatch");

        let storage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::COPY_SRC;
        let buffer = |words: usize| device.create_buffer(&wgpu::BufferDescriptor {
            label: None, size: (4 * words.max(4)) as u64, usage: storage, mapped_at_creation: false,
        });
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: None, size: std::mem::size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false,
        });
        let (params, m, v, grad) = (buffer(nparams), buffer(nparams), buffer(nparams), buffer(nparams));
        let (feats, targets, bkt) = (buffer(batch * 64), buffer(batch), buffer(batch));
        let (dacc, sact) = (buffer(batch * 2 * h), buffer(batch * 2 * h));
        let (dout, lossb) = (buffer(batch), buffer(batch));
        let partial = buffer(nchunks * stride);
        let loss_acc = buffer(loss_slots);
        let (items, entries, feat_items) = (buffer(2 * max_items), buffer(max_entries), buffer(inputs + 1));
        let pw1 = buffer(max_items * h);

        let common = COMMON.replace("{H}", &h.to_string())
            .replace("{B1}", &net.b1_offset().to_string())
            .replace("{W2}", &net.w2_offset().to_string())
            .replace("{B2}", &net.b2_offset().to_string())
            .replace("{NB}", &nb.to_string())
            .replace("{S}", &stride.to_string());
        let kernel = |src: &str, buffers: &[&wgpu::Buffer]| {
            let source = format!("{common}{}", src.replace("{CLIP}", &format!("{CLIP:?}")));
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: None, source: wgpu::ShaderSource::Wgsl(source.into()),
            });
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: None, layout: None, module: &module, entry_point: Some("main"),
                compilation_options: Default::default(), cache: None,
            });
            let entries: Vec<wgpu::BindGroupEntry> = buffers.iter().enumerate()
                .map(|(i, b)| wgpu::BindGroupEntry { binding: i as u32, resource: b.as_entire_binding() }).collect();
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None, layout: &pipeline.get_bind_group_layout(0), entries: &entries,
            });
            Kernel { pipeline, bind_group }
        };
        let kernels = [
            kernel(FORWARD, &[&params, &feats, &targets, &dacc, &sact, &dout, &lossb, &bkt]),
            kernel(DENSE_PARTIAL, &[&uniforms, &dacc, &sact, &dout, &lossb, &partial, &bkt]),
            kernel(DENSE_REDUCE, &[&uniforms, &partial, &grad, &loss_acc]),
            kernel(SPARSE_PARTIAL, &[&items, &entries, &dacc, &pw1]),
            kernel(SPARSE_REDUCE, &[&feat_items, &pw1, &grad]),
            kernel(ADAMW, &[&uniforms, &params, &m, &v, &grad]),
        ];
        let gpu = Self {
            device, queue, name: format!("{} ({:?})", info.name, info.backend), hidden: h, buckets: nb, kings: net.kings, nparams,
            uniforms, params, grad, feats, targets, bkt, items, entries, feat_items, loss_acc, kernels,
        };
        gpu.set_params(&net.params);
        // m and v start at zero
        let zeros = vec![0f32; nparams];
        gpu.queue.write_buffer(&m, 0, bytemuck::cast_slice(&zeros));
        gpu.queue.write_buffer(&v, 0, bytemuck::cast_slice(&zeros));
        gpu
    }

    pub fn set_params(&self, params: &[f32]) {
        self.queue.write_buffer(&self.params, 0, bytemuck::cast_slice(params));
    }

    /// One batch: forward, loss into `loss_acc[slot]`, gradients; with `optimise` also the sparse
    /// gradients and the AdamW step (learning rate, bias corrections from `step`)
    fn run(&self, p: &Prepared, slot: usize, optimise: Option<(f32, f32, f32, f32, f32)>) {
        let (lr, bc1, bc2, scale, wd) = optimise.unwrap_or((0.0, 1.0, 1.0, 0.0, 0.0));
        let nchunks = p.count.div_ceil(CHUNK);
        let u = Uniforms {
            count: p.count as u32, nchunks: nchunks as u32, slot: slot as u32, nparams: self.nparams as u32,
            lr, bc1, bc2, scale, wd, _pad: [0; 3],
        };
        self.queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(&u));
        self.queue.write_buffer(&self.feats, 0, bytemuck::cast_slice(&p.feats));
        self.queue.write_buffer(&self.targets, 0, bytemuck::cast_slice(&p.targets));
        self.queue.write_buffer(&self.bkt, 0, bytemuck::cast_slice(&p.buckets));
        if optimise.is_some() {
            self.queue.write_buffer(&self.items, 0, bytemuck::cast_slice(&p.items));
            self.queue.write_buffer(&self.entries, 0, bytemuck::cast_slice(&p.entries));
            self.queue.write_buffer(&self.feat_items, 0, bytemuck::cast_slice(&p.feat_items));
        }
        let h = self.hidden as u32;
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        {
            let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor { label: None, timestamp_writes: None });
            let mut dispatch = |k: &Kernel, x: u32, y: u32| {
                pass.set_pipeline(&k.pipeline);
                pass.set_bind_group(0, &k.bind_group, &[]);
                pass.dispatch_workgroups(x, y, 1);
            };
            dispatch(&self.kernels[0], p.count as u32, 1);
            dispatch(&self.kernels[1], (2 * h).div_ceil(64), nchunks as u32);
            let nb = self.buckets as u32;
            dispatch(&self.kernels[2], (nb * 2 * h + h + nb + 1).div_ceil(64), 1);
            if optimise.is_some() {
                dispatch(&self.kernels[3], (p.items.len() / 2) as u32, 1);
                dispatch(&self.kernels[4], self.kings.inputs() as u32, 1);
                dispatch(&self.kernels[5], (self.nparams as u32).div_ceil(256), 1);
            }
        }
        self.queue.submit([enc.finish()]);
    }

    pub fn wait(&self) {
        self.device.poll(wgpu::PollType::wait_indefinitely()).expect("GPU poll failed");
    }

    fn read(&self, buffer: &wgpu::Buffer, words: usize) -> Vec<f32> {
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None, size: (4 * words) as u64,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false,
        });
        let mut enc = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        enc.copy_buffer_to_buffer(buffer, 0, &staging, 0, (4 * words) as u64);
        self.queue.submit([enc.finish()]);
        staging.map_async(wgpu::MapMode::Read, .., |r| r.expect("GPU buffer map failed"));
        self.wait();
        let out = bytemuck::cast_slice::<u8, f32>(&staging.get_mapped_range(..).expect("GPU buffer view failed")).to_vec();
        staging.unmap();
        out
    }

    pub fn params(&self) -> Vec<f32> {
        self.read(&self.params, self.nparams)
    }

    fn losses(&self, slots: usize) -> Vec<f32> {
        self.read(&self.loss_acc, slots)
    }

    /// Gradient (summed over the batch) and summed loss of one batch at the current parameters,
    /// without an optimiser step (for checking against the CPU)
    pub fn gradient(&self, positions: &[PackedPosition], wdl: f32) -> (Vec<f32>, f64) {
        let p = prepare(positions, wdl, self.buckets, &self.kings, true);
        // An AdamW step with lr 0 and no decay leaves the parameters unchanged
        self.run(&p, 0, Some((0.0, 1.0, 1.0, 0.0, 0.0)));
        (self.read(&self.grad, self.nparams), self.losses(1)[0] as f64)
    }

    /// Mean loss over a set of positions
    pub fn loss(&self, data: &[PackedPosition], wdl: f32, batch: usize) -> f64 {
        let chunks: Vec<&[PackedPosition]> = data.chunks(batch).collect();
        for (i, c) in chunks.iter().enumerate() {
            self.run(&prepare(c, wdl, self.buckets, &self.kings, false), i, None);
        }
        let total: f64 = self.losses(chunks.len()).iter().map(|&x| x as f64).sum();
        total / data.len().max(1) as f64
    }
}

pub fn train_gpu(data_path: &Path, out_dir: &Path, cfg: &Config) {
    let t = Instant::now();
    let data = cut_data(load_data(data_path), cfg.cut);
    let split = data.len() - (data.len() as f32 * cfg.valid) as usize;
    let (train, valid) = data.split_at(split);
    println!("{} positions ({} train, {} validation) loaded in {:.1?}", data.len(), train.len(), valid.len(), t.elapsed());

    let net = match &cfg.resume {
        Some(path) => Network::load(Path::new(path)).expect("cannot load checkpoint"),
        None => Network::random(cfg.hidden, cfg.buckets, cfg.kings, cfg.seed),
    };
    let batches_per_epoch = train.len() / cfg.batch;
    assert!(batches_per_epoch > 0, "fewer positions than one batch");
    let valid_batches = valid.len().div_ceil(cfg.batch);
    let gpu = Gpu::new(&net, cfg.batch, batches_per_epoch.max(valid_batches));
    let (beta1, beta2) = (0.9f32, 0.999f32);

    fs::create_dir_all(out_dir).unwrap();
    let mut log = fs::OpenOptions::new().create(true).append(true).open(out_dir.join("log.txt")).unwrap();
    let msg = format!("hidden {} buckets {} king buckets {} epochs {} batch {} lr {} -> {} wdl {} wd {} gpu {} train {} valid {}",
        net.hidden, net.buckets, net.kings.count, cfg.epochs, cfg.batch, cfg.lr, cfg.lr * cfg.lr_end, cfg.wdl, cfg.weight_decay, gpu.name, train.len(), valid.len());
    println!("{msg}");
    writeln!(log, "{msg}").unwrap();
    let v0 = gpu.loss(valid, cfg.wdl, cfg.batch);
    println!("initial validation loss {v0:.6}");
    writeln!(log, "initial validation loss {v0}").unwrap();

    let total_steps = (batches_per_epoch * cfg.epochs) as f32;
    let (batch, wdl, epochs, seed, buckets, kings) = (cfg.batch, cfg.wdl, cfg.epochs, cfg.seed, net.buckets, net.kings);
    let (tx, rx) = mpsc::sync_channel::<Prepared>(2 * PREP_GROUP);
    thread::scope(|s| {
        // Producer: the same shuffled order as the CPU trainer, batches prepared in parallel
        s.spawn(move || {
            let mut rng = Rng(seed ^ 0x5EED);
            let mut order: Vec<u32> = (0..train.len() as u32).collect();
            for _ in 0..epochs {
                for i in (1..order.len()).rev() {
                    order.swap(i, rng.below(i + 1));
                }
                for first in (0..batches_per_epoch).step_by(PREP_GROUP) {
                    let group: Vec<Prepared> = (first..(first + PREP_GROUP).min(batches_per_epoch)).into_par_iter().map(|b| {
                        let positions: Vec<PackedPosition> = order[b * batch..(b + 1) * batch].iter().map(|&i| train[i as usize]).collect();
                        prepare(&positions, wdl, buckets, &kings, true)
                    }).collect();
                    for p in group {
                        if tx.send(p).is_err() {
                            return
                        }
                    }
                }
            }
        });

        let mut step = 0i32;
        for epoch in 1..=epochs {
            let t = Instant::now();
            for b in 0..batches_per_epoch {
                let p = rx.recv().expect("batch producer stopped");
                step += 1;
                let progress = step as f32 / total_steps;
                let lr = cfg.lr * (cfg.lr_end + (1.0 - cfg.lr_end) * 0.5 * (1.0 + (std::f32::consts::PI * progress).cos()));
                let (bc1, bc2) = (1.0 - beta1.powi(step), 1.0 - beta2.powi(step));
                gpu.run(&p, b, Some((lr, bc1, bc2, 1.0 / batch as f32, cfg.weight_decay)));
                if b % 16 == 15 {
                    gpu.wait();
                }
            }
            let train_loss: f64 = gpu.losses(batches_per_epoch).iter().map(|&x| x as f64).sum::<f64>() / (batches_per_epoch * batch) as f64;
            let valid_loss = gpu.loss(valid, wdl, batch);
            let secs = t.elapsed().as_secs_f64();
            let msg = format!("epoch {epoch:3}  train {train_loss:.6}  valid {valid_loss:.6}  {:.0} positions/s  {secs:.0}s",
                (batches_per_epoch * batch) as f64 / secs);
            println!("{msg}");
            writeln!(log, "{msg}").unwrap();
            let net = Network { hidden: net.hidden, buckets: net.buckets, kings: net.kings, params: gpu.params() };
            net.save(&out_dir.join(format!("epoch-{epoch}.f32"))).unwrap();
            net.quantise().save(&out_dir.join(format!("epoch-{epoch}.nnue"))).unwrap();
        }
    });
}
