# CCRL Blitz-style gauntlet

`run.sh <cadabra binary> [rounds] [hash MB]` plays Cadabra against four engines with known
[CCRL Blitz](https://computerchess.org.uk/ccrl/404/) ratings at the CCRL Blitz time control
(2'+1", 1 thread, ponder off, 256 MB hash for all engines), 100 games per opponent by default.
`rating.py <results/ccrl_*.pgn>` then gives Cadabra's maximum-likelihood rating with a 95% interval.
Games lost by an engine failure (illegal move, time forfeit) are left out.

| Engine | CCRL Blitz | Origin | Build |
| --- | --- | --- | --- |
| Axolotl 1.9 | 2518 | [louism33/Axolotl](https://github.com/louism33/Axolotl) tag release_1.9 | author's `axolotl_v1.9.jar`, run via the `axolotl-1.9` wrapper |
| Barbarossa 0.8.0 | 2621 | [nionita/Barbarossa](https://github.com/nionita/Barbarossa/releases/tag/0.8.0) | author's Linux release binary |
| Dumb 2.3 | 2833 | [abulmo/Dumb](https://github.com/abulmo/Dumb/releases/tag/v2.3) | author's `dumb-2.3-pext` Linux release binary |
| Stash 27.0 | 3049 | [mhouppin/stash-bot](https://github.com/mhouppin/stash-bot) tag v27.0 | `cd src && make ARCH=x86-64-bmi2 native=yes` |

The binaries (as `engines/axolotl_v1.9.jar`, `engines/barbarossa-0.8.0`, `engines/dumb-2.3`,
`engines/stash-27.0`), the 8moves_v3.pgn opening book and the fastchess binary go in this folder
and are not committed (see `.gitignore`).

Against Cadabra 3.0, Axolotl and Barbarossa lose over 90% of their games, so they add little
information; for a tighter estimate, replace them with engines rated closer to Cadabra (other
Stash versions cover a wide range of ratings).

Cadabra must be started directly, not through a wrapper script that redirects its stderr:
fastchess then aborts the tournament at startup ("Engine didn't respond to uciok").
