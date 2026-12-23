# Spike: drop-target — which folder does a place in a window stand for?

**Verdict: works with GNOME Files, and is built as `crates/underworld-dnd/src/locate.rs`.** An empty folder
is dropped there as a move; where it ends up is the answer, and it is removed at once. Not wired into
`underworld-host` yet.

Tested with GNOME Files 51.2 in a private headless GNOME, and with a test window in a private headless
KWin. **Not tested:** Dolphin and every other file manager (none was installed), the headset, real
external disks and network drives. "Another disk" below is a second tmpfs.

```
cargo test -p underworld-dnd
tools/locate-test.py            # needs GNOME Files; about 25 s
```

## What a drop leads to (GNOME Files)

| Dropped on | Answer |
|---|---|
| Background of a folder, as icons or as a list | that folder |
| A folder's icon, or its row in a list | inside that folder |
| Home in the sidebar, or in the path bar | that folder |
| A folder among search results | inside that folder |
| Folder on another disk, or a folder in it | that folder |
| Trash, in the sidebar or its own view | refused (`Trash`) |
| Recent; the background of a search inside a folder; an empty "search everywhere" | refused (`NotTaken`) |
| A folder that can't be written to | refused (`NotTaken`), no dialog |
| Text editor, terminal | refused (`NotTaken`); nothing is pasted |

A folder with the same name already there: Files asks "Merge Folder?" and nothing moves. Only seen by
forcing it; the name has 128 random bits.

In KWin, the test window moved the folder 1.5 s after the drop, and it was found then.

## Times

From the end of the drag to the answer: up to 5 ms on the same disk, 20 ms on another one (polled every
5 ms). An app that takes the drop but does nothing is given up after 20 s, as it may be asking the user.

## How it is found

- **Same disk:** a handle (`O_PATH`) opened before the drag still knows the path (`/proc/self/fd`),
  checked by device and inode.
- **Another disk:** the move is a copy and a delete, so the handle leads nowhere. The name is looked for
  in the locations that the file manager reports for its windows (`org.freedesktop.FileManager1`,
  `OpenWindowsWithLocations`), in the folders directly inside and above those, in the bookmarks, the
  user folders and the mount points. It has to be there, belong to the user and carry our mark (an
  extended attribute, which Files copies along; not required where a disk has none). Otherwise the
  answer is `NotFound`, never a guess.

## Side effects

- The name starts with a dot, so the folder doesn't show up. With a visible name it appeared briefly and
  was selected. With "show hidden files" on, that is to be expected again (not tested).
- No message and no dialog in Files from the drop itself.
- **Undo:** Files keeps the move as its last undo step, so the user's own last step can't be undone from
  there any more. Undoing ours changes no file, but shows an error ("No such file or directory", with
  the odd name of our folder in the cache). No way around it was looked for.
- The modification time of the target folder changes.
- The trash also gets a note (`.trashinfo`); it is removed with the folder.

## What can be left behind

Only `rmdir` is used, so nothing with content is ever removed; the one file that is deleted is the
trash's note under our own name. The check of the identity and the `rmdir` are two steps, as Linux has no
call for both.

After a crash, `tidy` at the next start removes the folder. The empty folder that held it, in the cache,
is the note of what to look for; it is kept for 30 days. Tested for both kinds of disk with Files still
showing the target. If the folder is on the same disk, but in a place that no window shows and that is no
usual place, one hidden empty folder stays there.

## For whoever wires it in

- Offer `Action::Move` only. With copy on offer, both the original and a copy remain.
- Files does the drop where the pointer is, so what the user sees highlighted is what they get.
- An answer is a path at that time. Check it again before writing a file there.
- Dolphin may open its "Move / Copy / Link" menu at the drop; the wait of 20 s is meant to cover that.
