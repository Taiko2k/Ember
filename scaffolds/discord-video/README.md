# Discord video

Makes a copy of a video that Discord accepts and plays in the chat.

## How it behaves

Pick up a video, open its menu and choose **Convert**. The second panel, **Convert to**, has three presets:

| Preset | Largest file | For |
|---|---|---|
| **Discord, 20 MB** | 20 MB | Everyone: the limit without Nitro. |
| **Discord Nitro Basic, 50 MB** | 50 MB | People with Nitro Basic. |
| **Discord small, 10 MB** | 10 MB | Quick to send and to load, also on a phone. |

The result comes out as an object of its own, with its progress shown while it is made. It is called like the original with `-discord` added. The original is never changed.

**What is made:** an MP4 with H.264 video (yuv420p) and AAC stereo sound that starts playing before it is fully loaded. That is the combination that plays most widely.

**Size and quality.** The size is always below the limit. For that:

- a short video is made in good quality, and is often much smaller than the limit;
- the longer a video is, the fewer bits each second gets. When that is too little for its size, the frame rate goes down to 30 at most, then the picture becomes smaller: 1080, 720, 540, 480 or 360 lines. It is never enlarged, except when a side is shorter than 64 pixels, because Discord's desktop app doesn't play that;
- when even 360 lines would no longer look decent, it says so, with the longest that would fit and a larger preset if one would do. It doesn't make mush. For a wide video with sound that is at about 4, 8 and 21 minutes for 10, 20 and 50 MB.

**Details**

- Shape and rotation are kept: a video filmed upright stays upright.
- HDR becomes normal colours with its highlights brought into range, if ffmpeg has the filters `zscale` and `tonemap`. Without them it looks pale.
- A variable frame rate becomes a constant one.
- With several sound tracks, the main one is kept, and the user is told. They are not mixed.
- Titles and other details in the file are left out, because phones write the place where a video was taken there.
- It converts one video at a time, on the processor and with low priority, so that VR stays smooth. The others wait.
- Cancelling stops at once and leaves nothing behind.
- A file that can't be read, has no picture or is cut off gives an error, not half a video.

## What it needs

`ffmpeg` and `ffprobe` with libx264, and Python 3. It doesn't use the network, and only writes to the temporary folder that Underworld gives it.

## Where the numbers come from

Looked up on 2026-12-23. Discord changes them now and then; they are at the top of `main.py` and in `scaffold.toml`.

- [File Attachments FAQ](https://support.discord.com/hc/en-us/articles/25444343291031-File-Attachments-FAQ), Discord help: 20 MB without Nitro (10 MB until August 2026), 50 MB with Nitro Basic, 1 GB with Nitro. There is no preset for 1 GB, because hardly any video needs one. MP4 with H.264 is among the video formats it lists.
- [API reference](https://docs.discord.com/developers/reference), Discord developer documentation: 20 MiB for all users, more with Nitro or in a boosted server. MB is the smaller unit, so that is what is used here.
- [Small videos won't play in the desktop app](https://support.discord.com/hc/en-us/articles/42015072654231--Known-Issue-Small-Videos-Won-t-Play-in-the-Desktop-App), Discord help: the 64 pixels.

## Tests

`python3 -m unittest discover -s scaffolds/discord-video/tests` makes its own clips with ffmpeg.
