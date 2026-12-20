#!/bin/sh
# Build the silent animated preview of the narrated Weave launch film for the README.
#
#   scripts/readme_launch_gif.sh path/to/Weave-Launch-Film-Narrated.mp4
#
# The source is the narrated MP4 linked from README.md:
#   https://github.com/user-attachments/assets/ac64331e-a6ac-4285-b3b8-dc86ebb852c1
# GitHub wraps uploaded MP4 files in a filename disclosure in the rendered README,
# so the README shows this GIF inline and links to the narrated MP4 for sound.
# Requires ffmpeg. Output: assets/launch-film.gif (800x450, 10 fps, 128 colors).
set -eu
src=${1:?usage: scripts/readme_launch_gif.sh path/to/video.mp4}
root=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd)
ffmpeg -v error -y -i "$src" \
  -vf "fps=10,scale=800:-1:flags=lanczos,split[a][b];[a]palettegen=max_colors=128:stats_mode=diff[p];[b][p]paletteuse=dither=bayer:bayer_scale=5:diff_mode=rectangle" \
  -loop 0 -map_metadata -1 "$root/assets/launch-film.gif"
ls -l "$root/assets/launch-film.gif"
