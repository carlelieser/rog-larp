# larp on the ROG Ally

For the ASUS ROG Ally RC71L (Z1 Extreme, 16 GB) with Bazzite. These scripts
are the ones of [`linux/`](../linux) with what this device needs on top; they
call those, and `linux/` itself stays as upstream has it.

| Script | On top of `linux/` |
| --- | --- |
| `setup.sh` | All that is needed before the first start, see [Once](#once). `--check` says what is in place. |
| `run.sh` | The settings below, `--console series-s`, the package's `options.ini`, and every run saved. |
| `build.sh` | Builds in a distrobox, as Bazzite has no compiler. `--make-box` makes it, once. |
| `tools/how-ended.sh` | Tells a crash from a stop, so that only a crash makes the next start a safe mode. |
| `tools/save-run.sh`, `tools/memwatch.sh` | The log, the memory over time and a summary of each run, in `~/.local/share/larp/runs`; with vkd3d-proton's log (`vkd3d.log`) where `ALLY_VKD3D_FAULT=1` turns it on (`config.example.env`): it names the memory the card read where it faulted. |

## Once

1. In the BIOS (volume down while switching on), set the UMA frame buffer to
   **4G**. With 6 or 8 GB the rest is too little for the game.
2. `git clone https://github.com/carlelieser/rog-larp.git`, then run
   `rog-larp/ally/setup.sh`. What is in place already it leaves as it is:

   - 8 GB of swap on disk, on again after every restart. It asks for your
     password for this.
   - `larp.exe`, built in a distrobox (a few minutes, and 3 GB of memory).
   - A Proton that runs the game: GE-Proton11-17 (600 MB), where there is none
     that does.
   - The settings the Ally is played with ([`settings.ini`](settings.ini)), where
     larp has none yet: ray tracing off, FSR, textures two levels down.
   - Your `Lossless.dll`, where Steam has Lossless Scaling
     ([below](#frame-generation) for a copy from elsewhere).
   - AMD's files for FSR 4, and the Proton prefix.

The game is yours to bring: the folder with `game_scarlett_master.exe`.

After a `git pull`, run `ally/build.sh`.

## In Lutris

- Executable: `<package>/ally/run.sh`
- Arguments: `"/path/to/game_scarlett_master.exe"`
- Disable the Lutris runtime. No environment variables are needed.

`<package>` is the checkout, or the folder of a package that has `bin/larp.exe`,
`linux/` and `ally/` side by side.

The first start translates the game's shaders, with a count at the top of the
window. It takes long, and that once.

## Settings

`run.sh` sets these where you have not; why each is there is in
[`common.sh`](common.sh). Your own go in `~/.config/larp/linux.env`
([`config.example.env`](config.example.env)).

| Variable | Value |
| --- | --- |
| `LARP_UMA` | `1` |
| `LARP_PACK_COPIES` | `1` |
| `LARP_TITLE_MEMORY` | `title` |
| `LARP_DSTORAGE_WORKERS` | `4` |
| `LARP_DSTORAGE_STAGING_MB` | `32` |
| `LARP_RESOLUTION` | `1080p` |
| `LARP_UPSCALER_SCALE` | `performance` |
| `LARP_FSR_MODEL` | `lite` |
| `LARP_MEMORY_LINE` | `1` |
| `LARP_CARD_TIMES` | `0` |

The rest is in the game, in F10. A package's `options.ini` can hold `frame_rate`
and `stream_budget`; leave the latter at `default`: the budget then follows the
free memory, from 2400 MB up. A number holds it where it is.

## Frame generation

With your own copy of Lossless Scaling, its LSFG fills the game up to 30
pictures a second, evenly spaced. This is on by default once its file is there;
the rate (**LSFG target rate**) and the rest are in F10. larp does not carry the
file: `ally/setup.sh` copies its `Lossless.dll` to `lsfg/` beside `larp.exe`, from
Steam's folder or from where you say (`ally/setup.sh --skip-swap --lossless-scaling "~/Downloads/Lossless Scaling.zip"`,
or its folder). Measured on the Ally at 1080p, the card's milliseconds for each
of the game's frames at 2x:

| Flow scale | Performance | Quality |
| --- | --- | --- |
| 100% | 3.0 | 4.3 |
| 75% (the default) | 1.6 | 2.9 |
| 50% | 1.2 | 1.8 |

## Blurry textures, pop-in, flicker

Look for `SAFE MODE` at the top of the run's `summary.txt`, or run
`ally/setup.sh --check`. larp starts in its safe mode after a run that crashed,
and holds the streaming budget at 2000 MB there, too little for the world; the
start after that one is normal again. Stopping the game from Steam or Lutris is
no crash: `run.sh` has it noted, and the next start is normal. The last lines of
`summary.txt` say how the run ended.
