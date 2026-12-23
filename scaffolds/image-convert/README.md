# Image conversion

Makes a copy of an image in another format: PNG, JPEG or JPEG XL.

## How it behaves

Pick up an image, open its menu and choose **Convert**, then a format in the second panel, **Convert to**. The result comes out as an object of its own, called like the original with the new extension. The original is never changed.

| Format | What is made |
|---|---|
| **PNG** | Without loss. Transparency is kept, and more than 8 bits per colour too. |
| **JPEG** | Quality 92 with full colour resolution. Transparent parts become white. |
| **JPEG XL** | From a JPEG: the same picture packed tighter, which can be turned back into exactly the same file. From others: no visible loss (distance 1), with transparency. |

Converting a JPEG XL that was made from a JPEG back to JPEG gives the original file again, byte for byte.

**It reads** PNG, JPEG, JPEG XL, GIF, WebP, TIFF, BMP, HEIC and AVIF. What counts is the content of a file and not its name. Other formats, such as SVG, are refused.

**Details**

- An image that its camera marked as turned is turned for real, and the mark is reset, so that no program turns it again. An exactly packed JPEG keeps everything as it is.
- The colour profile and the other details in the file are kept, such as the camera and the date, **and also the place where a photo was taken**. Only the small preview inside is dropped, because it no longer fits.
- Of an animation or a file with several pages, the first one is converted, and the user is told how many there were.
- Images for print (CMYK) become normal colours, which may look a little different; the user is told.
- An image that already has the chosen format is not made again; a message says so.
- A damaged image gives an error, not half a picture. So does one with more than 300 million pixels.
- Cancelling stops at once and leaves nothing behind.

## What it needs

- `magick` (ImageMagick 7) and Python 3;
- `cjxl` and `djxl` (libjxl) for JPEG XL only. Without them, choosing or opening JPEG XL says what is missing, and the rest works. ImageMagick's own support for JPEG XL isn't used: it can't keep a JPEG exactly.
- For HEIC and AVIF, an ImageMagick that was built with them.

It doesn't use the network, and only writes to the temporary folder that Underworld gives it.

**Files from strangers.** ImageMagick understands many formats, some of which are really programs, and reads instructions in file names. So the format is recognised here first and only the ones above are passed on, always by name. The converters see a link called `source`, never the real name. Memory, disk space and time are limited.

## Tests

`python3 -m unittest discover -s scaffolds/image-convert/tests` makes its own images with ImageMagick.
