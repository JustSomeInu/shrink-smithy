# Shrink Smithy

**Make videos smaller with HandBrake, without its hundred switches.** For macOS, Windows and Linux, in English and German.

![Shrink Smithy](assets/screenshot.webp)

## What it does

- Five clear goals, from "Balanced" to "Smallest file" (AV1: takes longer, and older devices may not play it). Advanced has the finer settings.
- Uses the graphics card where HandBrake supports it, otherwise the processor.
- Keeps videos under a size, for example 10 MB for a chat.
- Crop and trim on real frames, a queue that survives restarts, and a folder it can watch.
- Creates captions from the speech in a video, on the computer itself.
- Speaks English and German.

## Download

Take the file for your system from the [latest release](https://github.com/JustSomeInu/shrink-smithy/releases/latest). Everything the app needs is included.

| System | File |
| --- | --- |
| macOS (Apple chip) | `Shrink-Smithy_<version>_aarch64.dmg` |
| Windows (64-bit) | `Shrink-Smithy_<version>_x64-setup.exe` |
| Linux (64-bit) | `Shrink-Smithy_<version>_amd64.AppImage` |

[Smithy Hub](https://github.com/JustSomeInu/smithy-hub/releases/latest) installs and updates all Smithy apps in one place.

To check a download, put `SHA256SUMS.txt` from the same page next to it and run
`sha256sum -c --ignore-missing SHA256SUMS.txt` (macOS: `shasum -a 256 -c --ignore-missing SHA256SUMS.txt`).
On Windows, compare the result of `Get-FileHash <file>` in PowerShell with the list.

### First start

The apps are not signed with a paid certificate, so macOS and Windows warn once.

- **macOS:** open the app and close the warning. Then go to **System Settings → Privacy & Security**,
  scroll down to the note about Shrink Smithy and choose **Open Anyway**.
- **Windows:** when SmartScreen appears, choose **More info**, then **Run anyway**.
- **Linux:** make the `.AppImage` executable (file properties, or `chmod +x`) and start it.

### Updating

Install the new version over the old one: run the new `-setup.exe`, replace the app in
Applications, or swap the `.AppImage`. Settings are kept.

## How to use it

1. Drop videos or folders on the window, or press **Add files**.
2. Pick a goal on the right. The card at the top shows which encoder will be used.
3. Click **Output folder** to choose where files go. Without a choice they are saved next to the originals.
4. Press **Encode**. **Test** encodes a short piece first, to check quality and size. **Compare** then shows the original and the result of the same moment, with a line to drag between them.

Originals are only read, never changed.

## Privacy

Videos never leave the computer. The only download is the speech model for captions, after asking. Once per start the app asks GitHub whether there is a newer version. This can be turned off, and nothing is installed by itself. If something goes wrong, **Copy report** puts a short text on the clipboard without file names or
folders. Nothing is sent by itself.

## Good to know

### Opening videos

Drop videos or folders on the window, or use "Open with" in the file manager. The app
offers itself for common video files but never becomes the default for them. It runs once:
files opened while it is running go to its window. Size, position and the last tab are
remembered.

### Watch folder

Choose a folder under the source list and videos that appear in it (or its subfolders)
are added once they have not changed for 10 seconds and can be read: to the source list, or straight into the
queue with the current settings when "Start automatically" is on. Videos that were
already there, the app's own outputs and files named like them (ending in the filename
suffix) are skipped. Originals are only read. The folder may disappear and return, for
example on an external drive. Watching is off until a folder is chosen.

### Crop & trim

Edit on a source shows real frames of the video, where you drag the crop and pick where
the encode starts and ends. This applies to that file only, on top of the shared
settings; Undo on the source removes it. The frames come from HandBrakeCLI (single VP8
frames shown as WebP), so no other tool is needed. When a file has sound, HandBrake may
place the start and end a frame or two off.

### Pause

Pause stops the running encode where it is and starts no other until Resume. With "Pause
on battery" (off by default) the queue does the same while the computer runs on battery
and goes on when mains power is back; "Continue anyway" overrides it until then. Power
coming back never ends a pause you made yourself. A computer whose power state cannot be
read counts as plugged in. An encode that has only seconds left is finished first.

### After a restart

The queue is saved whenever it changes, with the settings, crop, trim and tracks of each
file. After a restart or crash the files that were not done are back in the list and wait
until you press Start. A file that was being encoded starts over; its unfinished output is
removed, and nothing else is. Files whose source cannot be found are marked. An encoder
left behind by a crash is ended.

### When finished

In Advanced, below the queue: play a sound, open the output folder, or put the computer to
sleep once the whole queue is done. All are off by default. Sleep waits 30 seconds with a
large Cancel button, and does not happen if a file failed or was cancelled, or if
something new was started.

A finished file has a "Send to" button when Cut Smithy is installed and has been opened once.

### When an encode fails

The queue says why in plain words, for example that the drive is full or the source cannot
be read. Advanced has the complete HandBrake log of each file. "Copy report" copies the app
version, system, error and the end of the log, without your home folder, file names,
passwords or link details; nothing is sent.

### Fit under a size

Choose 10, 25, 50, 100 MB or your own number below the output folder, for example for a chat
or mail limit. 1 MB is 1,000,000 bytes. A video that fits anyway is encoded as chosen;
otherwise the bitrate is worked out from the (trimmed) length, in two passes where the encoder can,
and sound and resolution go down where that looks better. Before you start, the app says
which videos will look poor or are too long for the limit. The finished file is measured;
one that came out too large is encoded once more, and marked if it is still too large.

### Captions

"Create captions" turns the speech in a video into subtitles that can be switched on and off
while watching (for WebM, an `.srt` file next to the video). Choose the spoken language or
leave it on Automatic. Advanced adds all other languages, larger speech models, translation to
English and captions burned into the picture. The first time, the app asks before it downloads
a speech model (190 MB); after that everything happens on your computer. It takes a while,
more with a larger model. Speech recognition makes mistakes, names most of all. On a PC it needs a processor with AVX2
(most from 2013 on). If it fails, the video is still encoded and the queue says why.

### Disk space

Before and while encoding, a line warns when the output drive will probably run full. The
figure is an estimate: bitrate times length for Average Bitrate, the size of the source
otherwise (only the trimmed part counts), and what has been written once an encode is under
way. Jobs on the same drive are added up. It never stops an encode, and stays quiet when the
free space cannot be read.

### Closing

Closing the window stops a running encode; unfinished files stay in the list for the next start.
On Linux there is also a **Quit** button at the top right, and `Ctrl+Q`, for desktops where the X of
the title bar does not reach the app.

### Language

The app speaks English and German. It follows the system; the menu at the top right changes it.
Logs and error reports stay English.

## For developers

### Develop

```bash
scripts/prepare-sidecar.sh      # copies HandBrakeCLI into src-tauri/binaries/ (needed once)
cd src-tauri && cargo tauri dev
```

`HandBrakeCLI` is resolved from the sidecar folder first, then `/opt/homebrew/bin`,
`/usr/local/bin`, then `PATH`. Settings are stored in
`~/Library/Application Support/handbrake-gui/config.json` (macOS).

### Test

```bash
cd src-tauri && cargo test
# end-to-end against a real HandBrakeCLI (encodes every preset, tests cancel):
HB_SAMPLE=/path/to/short-clip.mov cargo test -- --ignored
```

### Releases

Set the version in `src-tauri/tauri.conf.json` and `src-tauri/Cargo.toml`, commit, and push the tag `v<version>`.
`.github/workflows/build-releases.yml` stops if the two do not match. It builds the three files into a draft,
adds `SHA256SUMS.txt` and publishes the release once every build has succeeded. Started by hand,
the workflow only builds and keeps the files for a few days, without a release.

The workflow puts the official HandBrakeCLI into every build. HandBrake has no Linux program to
download, so there it is built from the official source release.

Builds are unsigned. The icon is `assets/icon.svg`, rendered to `src-tauri/icons/app-icon.png` (1024 px); then
`cd src-tauri && cargo tauri icon icons/app-icon.png`.

## License

Copyright © 2026 JustSomeInu. Free software under the [GNU General Public License](LICENSE), version 3 or
later. It comes without any warranty.

## Third-party parts

The app starts [HandBrakeCLI](https://handbrake.fr), which is included in the downloads and licensed under the GPL, version 2. This is not an official HandBrake project.
