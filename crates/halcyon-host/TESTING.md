# Testing halcyon-host in the headset

What was checked without a headset (simulated Monado and `--headless`, both with
`--fake-bridge`): the dock renders (icons, tooltip, shown glow, running dots, Halcyon symbol,
clock), clicks on dock items send `ActivateItem`, 3 windows curve, 1 to 2 are flat, a dock click
on a shown window hides it, the Halcyon symbol sends `HideAll`, clicks into windows send
`FocusWindow` then `PointerButton`, B tap gives a right click, and a module hot reload keeps the
state. What follows needs the real extension and a headset.

## 0. Build

```sh
cd <repo>   # the project root
CARGO_TARGET_DIR=target/host cargo build --release -p halcyon-host
(cd crates/halcyon-host/modules/dashboard && CARGO_TARGET_DIR=../../../../target/host \
   cargo build --release --target wasm32-unknown-unknown)
tools/install-envision-host-plugin.sh     # once: "Halcyon (host)" in Envision's plugin list
```

## 1. First run: from a terminal, to approve the extension

The GNOME extension asks once per host binary (a consent dialog on the desktop). Start Monado
(Envision, without the plugin), then:

```sh
tools/halcyon-host-run.sh &
tail -f $XDG_RUNTIME_DIR/halcyon-host.log
```

Approve the extension's dialog on the desktop. The log
then shows `Hello` OK and `[dbus] ItemsChanged: N items`. The token is stored in
`~/.config/halcyon/halcyon-host-token`, so later starts (also from Envision) don't ask again,
until the binary changes. Quit with `pkill -INT halcyon-host` (or the menu button, see 6).
From now on Envision can start it: enable "Halcyon (host)" in the plugin list.

## 2. The dock looks like the reference

Put the headset on. Below the (empty) window area, about 35 cm in front of the anchor and
47 cm lower: the smoked island (`CONCEPT/old/launcher-smoked-island-ref.png`).

- [ ] Favorite apps with their real icons; apps without an icon show their initial on a tile.
- [ ] A separator, the Halcyon symbol, the clock (24 h, local time).
- [ ] Laser on an item: hover fill, tooltip above it with the app name (or window title).
- [ ] Glass: the island picks up the sky's light; moving your head shifts it softly.
- [ ] Text is sharp at 1 m (no shimmer, no blur). Compare against the reference image.

## 3. Open three apps: the row curves

- [ ] Click three favorites in the dock. Each window appears on the dashboard, the item gets
      the shown glow and a pill.
- [ ] 1 window: one flat panel, 2: two flat panels side by side, 3: the row curves around
      you (each window faces you, same distance).
- [ ] Popups (a menu, a dropdown) appear 1 cm in front of their window, aligned with it.

## 4. Click and type in each window

For each of the three windows:

- [ ] Point and click: the click lands where the ring is (check text fields, buttons near the
      edges, and on the curved outer windows). The first click on another window focuses it.
- [ ] Drag (select text, move a slider): holds keep it steady.
- [ ] B tap on a window: context menu at the pointer, as a popup in front.
- [ ] Stick up/down over a window: it scrolls. Over the dock: no desktop scroll.
- [ ] Type with the desktop keyboard: the text goes into the focused dashboard window.
- [ ] `halcyonctl context`: `lasers[1]` names the window under the laser (`id`, `title`) or
      the dock item (`widget.id` e.g. `app:org.gnome.Calculator.desktop`); `windows` lists the
      three with `focused`; `dock_items` lists the items.

## 5. Hide via the dock

- [ ] Click the item of a shown window: it disappears from VR (still running, the item keeps
      its pill, the glow goes). The others re-tile (3 -> 2: back to flat).
- [ ] Click it again: it comes back.
- [ ] Apps with several windows show one item per window; each toggles its own window.
- [ ] The Halcyon symbol hides all windows.

## 6. Closing the overlay keeps the windows

- [ ] Menu / system button: the dashboard hides (windows, dock and lasers in a game; in Home the
      sky stays). Toggle again: it comes back 1.2 m in front of where you look now, with the
      same windows.
- [ ] While the overlay is closed the windows stay on the dashboard (not back on the desktop).

## 7. Exit returns the windows

- [ ] Stop the plugin in Envision (or `pkill -INT halcyon-host`). All dashboard windows are back
      on the desktop, and the virtual monitor is gone (log: `cleanup: OK`).
- [ ] No leftover `Meta-*` monitor in GNOME Settings > Displays.

## Also check

- Play-space move (left Y double-tap and hold), B hold / double-tap-hold: see section 8.
- Hot reload: edit `crates/halcyon-host/modules/dashboard/src/lib.rs`, rebuild the wasm: the dock
  changes in place, state kept. Edit the theme TOML: the dock restyles.
- `halcyonctl stats`: `ui_ms` (frames that re-rendered the dock) and fps.

## 8. Voice, agent orb, bubbles, haptics

Build everything (voice uses ROCm/HIP, so `/opt/rocm/bin` must be on PATH):
`PATH=/opt/rocm/bin:$PATH CARGO_TARGET_DIR=target/host cargo build --release -p halcyon-host`, and the agent
module: `(cd crates/halcyon-host/modules/agent && CARGO_TARGET_DIR=../../../../target/host cargo build --release --target wasm32-unknown-unknown)`.
Models: `~/.local/share/halcyon/models/ggml-large-v3-turbo.bin` (+ `ggml-base.en.bin` for live partials). The log shows
`[voice] model ready` within about a second of starting (loaded on a worker thread; frames never wait).

Real run: `tools/halcyon-host-run.sh` (add `--fake-agent` to avoid spending usage while testing; the agent is Codex by default, `--agent claude` for Claude Code).

- [ ] **Dictate into a window.** Point at a text field in a window, hold right B (about 0.3 s, then speak): the ring
      turns red, a panel near your right hand shows `Dictating -> <App> - <title>`, a level meter and the words as they
      are recognised (about once a second). Release: "Sent" and the final text; the window is focused and the text typed.
- [ ] **First dictation, and after 5 minutes without one.** Speak as soon as the ring is red: the panel may say
      "Getting ready, just keep talking" for a moment, and the first words are in the text.
- [ ] **Cancel.** Hold B, speak, tap A (right A, or X on the left): ring back to normal, widget says "Cancelled",
      nothing typed, no click goes through.
- [ ] **Release off a window.** Start dictating on a window, then point at the empty sky: the panel keeps showing the
      starting window and the text is typed there on release. Pointing at another window instead types into that one.
- [ ] **Dictate into nothing.** Point at the empty sky for the whole dictation: after release the widget says "Not typed: the laser pointed at nothing".
- [ ] **Several agents.** Settings, Agents tab: switch two on. Each has an orb with a label (sign, name, status); the
      chosen one's label is outlined and only its bubbles show. Double-tap B with the laser on the other orb: the outline
      and the bubbles move to it. Tap and hold B: the widget names who hears you. Ask the second while the first is
      working: it says that it waits, and starts when the first is done. Move both orbs, restart: they are where they were.
- [ ] **Local agent.** With Ollama and a model that can see (such as `qwen3.8`): Settings, Agents tab, switch Local on and
      choose its orb. Point at a window, tap and hold B and ask what it shows; ask about a picture and a text file from the
      file manager, too. Ask "and what is left of that?" without pointing at anything new. Forget clears the bubbles.
- [ ] **Graphics memory.** The bar at the end of the status row (AMD only) follows the System page. It fills within 2 s of a
      model loading, is amber from 80% and red from 92%, and is readable at a small dashboard size.
- [ ] **Its model.** With Local on, the Agents tab lists the models of Ollama. Choose another one while it is loaded: the graphics memory bar falls, the next answer comes from the new one, and it is still chosen after a restart.
- [ ] **Suggested models.** Get shows the size and asks; Download shows a progress bar at once, Stop ends it, and the finished model is in the list above. Without Ollama running, the tab says so.
- [ ] **The page in a browser.** Restart the browser while an agent is on. Point at it and ask the local agent about something further down the page than what shows. Ask a cloud agent for the address: a bubble shows the one that was sent. The same with Chrome.
- [ ] **What it can do.** Ask where a folder is: the file manager shows it. Ask for a note, for a folder with some files, and to move an object. "Make me a picture of a unicorn" uses the printer. Ask it to save a real file: nothing is written before Allow.
- [ ] **A folder's files.** On a folder object choose Place only the files, then drag Move to a folder with the same names in it: all arrive, none is overwritten, the note says how many. Undo move brings them back. With a window of another file manager, too.
- [ ] **The folder on show.** With the file manager open, point at an empty spot of it and ask the local agent what is in this folder; then at a file.
- [ ] **Local agent and stutter.** In a game or a moving scene: ask it about a window, once right after switching it on (the
      model loads) and once more. Watch for stutter while it loads, while it reads the picture and while it writes. The log
      has the times of each part (`[agent] local: ...`), but nothing of what was said.
- [ ] **Bubbles face you.** Move an orb far to the left, far to the right and behind you: the bubbles stay on its right
      as you look at it, and bubbles, label and stop button face you. They follow when you walk round, without trembling
      while you stand still.
- [ ] **Orbs on SteamVR.** They look round, face you, have no box or dark edge around them, and can be moved, chosen and
      stopped as on Monado. The bubbles show beside the chosen one.
- [ ] **Switch agents.** Settings, Agent card: pick another agent. The bubbles clear and the next request starts that
      program (`[agent] started ...`). The choice is still there after a restart. Ask each one to run a command: it must
      show Allow / Deny first.
- [ ] **Agent.** Double-tap B and hold on the second press: widget says `Listening to you -> Agent`, the orb turns
      cyan and ripples with your voice. Release: your words appear as a bubble (right, warm tint), the orb goes thinking
      (lavender), working (teal pulse per tool call, tool chips appear), amber when an approval bubble shows, a pale
      flash when done. The first real request starts `codex app-server` (look for `[agent] started ... pid`; `--agent claude` starts `claude`).
- [ ] **Context.** `halcyonctl get-snapshot` right after a B press holds what you pointed at; the request's context is
      that snapshot (taken at the press), names only.
- [ ] **Stop.** While the orb is working, tap A with the laser on the orb, or click the small stop button under it:
      the turn ends, bubble "Stopped.", the conversation continues on the next request (same session).
- [ ] **Approval.** Ask for something outside the allow list (e.g. "restart pipewire"): an approval bubble with
      Allow / Deny appears by the orb, a stronger pulse in the right controller; Deny keeps the agent going.
- [ ] **Orb grab.** Grip with the laser on the orb and move: it follows; release saves the spot
      (`~/.config/halcyon/orb.json`); it keeps its place relative to the dashboard when the dashboard is re-placed.
- [ ] **Haptics.** A light pulse when the laser moves onto a new dock item (and onto the orb), a stronger one on a click on
      a dock item, on listen start and on the stop button. `--no-haptics`, `--no-hover-haptics`, `--haptic-hover 0.2,15`,
      `--haptic-click 0.4,30`, `--haptic-scale 0.5` change them. (No sound tick: not built.)
- [ ] Scroll the bubbles: point at them and push the stick; older bubbles fade.

Codex specifics: a command that needs the session D-Bus (`halcyonctl`) or leaves the sandbox must show an
Allow/Deny bubble (Deny: the agent carries on and tells you); stop mid-turn ends the turn and the next request continues the
same thread; kill `codex app-server` during a turn: an error bubble, and the next request resumes the thread.
A one-request check without a headset: `tools/halcyon-host-run.sh --headless --fake-bridge --fake-voice --seconds 60 &` then
`halcyonctl voice say "This is a connection test. Reply with exactly: Halcyon agent connected. Do not use any tools."`
and `halcyonctl voice state` (thinking, then an agent bubble, then done).

### Windows without a headset

`tools/window-test.py` runs the extension in a private headless GNOME together with `halcyon-host --headless-bridge`,
and checks the picture of each window, clicks, menus, dialogs, pins, raising, resizing and closing. It takes about a
minute, and does not touch the desktop session. `--keep` keeps the logs and eye pictures.

### Voice / agent without a headset

`--fake-voice` (scripted recogniser, no microphone) and `--fake-agent` (replays `testdata/fake-agent.jsonl`, no usage)
with `halcyonctl voice`:

```sh
target/host/release/halcyon-host --headless --fake-bridge --fake-aim --fake-voice --fake-agent --seconds 120 &
V=target/host/release/halcyonctl
$V voice agent-start; sleep 2; $V capture /tmp/halcyon-cap     # red ring, transcript widget, cyan orb
$V voice agent-stop; sleep 7; $V capture /tmp/halcyon-cap      # bubbles, approval, amber orb, stop button
$V voice approve any; $V voice say "again"; $V voice stop     # allow, new request, interrupt
$V voice dictate-start; $V voice cancel                       # "Cancelled"
$V voice state
```

Real recogniser without a headset: `pactl load-module module-null-sink sink_name=vtest media.class=Audio/Sink`,
`espeak-ng -w say.wav "text"`, start the host with `--voice-source vtest.monitor` (no `--fake-voice`),
`voice dictate-start`, `pw-play --target vtest say.wav`, `voice dictate-stop`; unload the module afterwards.
Dictation targets the current fake aim (`halcyonctl aim win:0,500,400` after opening an app from the dock).

## Without a headset

```sh
XRT_NO_STDIN=1 SIMULATED_ENABLE=1 monado-service &     # only if no Monado is running
target/host/release/halcyon-host --fake-bridge --fake-aim --seconds 60 &
target/host/release/halcyonctl aim dock:111,90; target/host/release/halcyonctl click
target/host/release/halcyonctl capture /tmp/halcyon-cap   # eye_left.png / eye_right.png
target/host/release/halcyonctl context
```

`--headless --fake-bridge --fake-aim` does the same without OpenXR. Dock item x positions:
read `lasers[1].widget` in `halcyonctl context` while moving the aim.

## Control legend

Take "Controls" out of the gizmo drawer. Without a headset, `halcyonctl pads index` (or `touch`, `generic`, `simple`,
`steamvr:knuckles`, `steamvr:vive_controller`) sets the controllers it shows; without a name it shows the real ones again.
`HALCYON_LEGEND_OUT=DIR cargo test -p halcyon-host legend_pictures -- --ignored` draws it straight on for each controller.

- [ ] In the headset: the dials have the buttons of the controllers in use, the texts can be read at arm's length and the white does not glare, and the texts of each hand follow what it points at and holds.
- [ ] Every text is true for the button it is at, also with SteamVR.

## Media bars

`--fake-bridge` shows three made-up players; their buttons work (`halcyonctl aim panel:8,618,72` is
the lowest bar's next button, panels 8 to 10 are the bars). Without it the host follows the
players on its session bus. In the headset:

- [ ] With no player running there is no bar. Start one: its bar fades in above the status row, with cover, title and time.
- [ ] Play, pause, skip and drag the progress line. The time follows, also after seeking in the player itself.
- [ ] Start a second and third player, then close the first: its bar fades out and the others slide down.
- [ ] Is the third bar comfortable to look at, at the smallest and the largest window size?
- [ ] Turn off **Load covers from the web**: a player that links to its covers shows its icon.

## File objects

`tools/drag-test.py` drags files between apps and VR in a private headless GNOME and a private headless
KWin at the same time, in about two minutes, also with the trash (one of its own) and a scripted dictation. Its
`-gizmo` parts test the drawer, the empty folder and the text. Inputs, buttons and results need a host with a gizmo for
tests; how to build it is at the top of the script. `tools/locate-test.py` tests how the folder at a place in a window is
found, with GNOME Files. In the headset:

- [ ] Drag a file from Files or Dolphin off its window: a see-through object flies to your hand. Go on to another window and release: an ordinary drop, and the object is gone.
- [ ] Release in the air instead: the object is solid and stays by your hand.
- [ ] Grip it with your hand on it, off its centre: it turns around the point you hold. With two objects close together you get the one that lit up.
- [ ] Point at a distant one and grip: it follows the laser at its distance. Each thumbstick flick moves it 75 cm; pulled all the way back it is in your hand.
- [ ] Hold a gizmo or a text and flick up towards the dashboard or a floating folder: the notch that would end near it, or behind it, stops just in front. The next flick down brings it back to where it was.
- [ ] Hold a file and aim at the file manager, a floating folder or a window: a gray laser ends there, and there is none when you aim at nothing. It is easy to see on dark and light windows.
- [ ] Let go while only the gray laser is on a folder in the file manager: nothing moves, and nothing lit up before. The same after a flick up and down again. Bring your hand with the file right up to the page: the folder lights up, and letting go moves the file.
- [ ] Dictate into a text object, held and resting, also close to your face: the pop-up at your right hand is always in front of it.
- [ ] Flick up: the file goes there and follows the laser, still held with the grip. Let go over a folder in the file manager, over a floating folder, and over a folder in Files or Dolphin: it is dropped there. An app that doesn't take it gives it back.
- [ ] Flick down: it is in your hand again. Do it a few times without letting go; also move the laser off the surface instead. Let go: it stays, or flies on after a swing.
- [ ] Drag a file with the trigger from the file manager, from an open folder and from a window of Files or Dolphin, and flick down each time: it comes into your hand, nothing is dropped in the window, and the mouse button isn't stuck there afterwards (select some text). Let go of the trigger: it stays.
- [ ] Take a sort gun from the drawer. Drag a folder with the trigger out of the file manager, and out of an open folder. Aim at the gun's input and let go: the folder stays by your hand and is connected. The same with your hand brought to the gun, without aiming.
- [ ] Drag the wire of the gun's input onto a folder in the file manager: that lights up and is connected, with no object. Onto a file or the empty page: the folder that is shown is. Onto a folder object: that one, or a folder in it if it is open.
- [ ] The same with the input of the cropper onto a picture and of the video converter onto a video. On anything else the wire turns grey, and letting go says what it takes.
- [ ] Hold a file and aim at a gizmo that takes it: a gray laser. Flick up and let go: it is connected.
- [ ] While you hold or drag a file over the file manager and the dashboard, nothing ticks, lights up or opens a preview. Only the frame and the folder that takes it show.
- [ ] Bring a file towards a floating folder: the frames show from about 10 cm. Is that the right distance, also with several folders close together? A file picked up right beside a folder doesn't go into it by itself.
- [ ] Let go while swinging your arm: it flies on and drops, and vanishes when it is far away. Let go gently: it stays, or glides a hand's width or two and stops. A quick flick sends it straight off until it vanishes. Is the throwing speed natural?
- [ ] Hold it in one hand and pull the trigger of the other on its left ring: a wire follows to the window, and releasing there copies the file.
- [ ] Do the same from the red ring onto another folder: a red wire, and the file is moved. The object stays, and copying from it afterwards works. Also with Dolphin, and with a large file to another drive: the object stays until the file is there, then vanishes.
- [ ] Put two objects in front of a window and drag a wire from one over the other, and over its rings: the other rings are dim, the wire's end is grey, and the reason beside it is readable, near and far. Letting go there gives two short pulses, the wire springs back, and the window behind gets nothing. Over its own object, letting go just cancels. Also with one hand.
- [ ] With one hand: hold an object and the thumbstick back. The left ring lights up, then the wire appears. Tap right and left: the ring and the wire change. Click the trigger over a folder: it drops there. Try letting go of the object first, and tapping forward to cancel. A short flick back still pulls the object closer. Are the 0.4 s right?
- [ ] The two rings are easy to tell apart and to hit, from near and far, and their icons are readable.
- [ ] The trigger or `A`/`X` while holding a picture shows it large; holding a folder opens it. Take a file out with the other hand's trigger: into the air, and into a window.
- [ ] Open a folder with many files, held and at arm's length: the names, the count and the range are readable, and up / down scrolls it smoothly, also when you only point at it. The pictures come in while it stays smooth.
- [ ] Grip a file in it: it is in your hand as an object of its own, the one in the folder is outlined while you hold it, and nothing changes on disk.
- [ ] Thumbstick right while holding an object opens its menu; up, down, trigger and left work and don't move the object. The same with the laser on the three dots. The text is readable, and the path in "Move to trash?" too.
- [ ] Open and Show in Files bring up the app and the file manager, on the desktop or in VR.
- [ ] The gizmo drawer opens from the cube on the rail, below the dock's left end, and a press brings a gizmo to your hand. The VR keyboard doesn't hide it.
- [ ] Empty folder: bring a file close: both glow in cyan with a light tick, and letting go puts it in. The red border and the question mark are clear. Drag its left ring, then its red ring, into a folder in Files and in Dolphin: a folder with the files is there within a second or two, nothing else is left behind, and after the red ring the border is gone.
- [ ] The same into a place that takes no files, such as a terminal: a note says that the folder wasn't found, and nothing is written.
- [ ] Text: say something, type something, and drag its left ring into an editor, into a folder, and let go in the air: that one has a yellow border and a clock. Yellow is easy to tell from the amber of the laser.
- [ ] Put away asks first when a red object holds something.
- [ ] Trash: Cancel is selected first. After Confirm the object fades away and the file is in the desktop's trash, from where it can be restored. A file on a drive without a trash stays, and a note says so.
- [ ] Rename: hold B and say a name while pointing at a window: it goes into the box and not into the window, and the extension stays. Halcyon's keyboard types into the box. Rename changes the name on the object, in the file manager and in an open folder. A name that is taken is refused.
- [ ] Move the desk's mouse a little, then drag from a ring to a window: it still copies.
- [ ] With six objects out, one of them an open folder, everything stays smooth.
- [ ] Let go of several objects in one place and take the hands away: after a second they part slowly, up, down and to the sides, and stop. Is the speed right, and the space between them? One under the laser, or with its menu open, stays where it is.
- [ ] Bring a file to a gizmo that lies among others: nothing slips away from the file, and once joined the two move together and stay connected.
- [ ] Scrolling, text selection and moving windows work as before.

### Audio and video files

Without a headset: a build with `--features test-gizmo` puts the files in `HALCYON_TEST_FILES` (separated by `:`) into
the room. `halcyonctl aim button:N,0` aims at play, `button:N,40` at 40 percent of the bar.

- [ ] Hold an audio file and click: it opens and plays, on the output chosen in the settings. Click again: silence.
- [ ] The same with a video: lips and sound fit, also after a pause, after dragging the bar and after some rounds.
- [ ] While holding it, push the stick to the left: it pauses, and plays again.
- [ ] Drag the bar with either hand, also past its ends. The object stays where it is, nothing behind it is clicked.
- [ ] Open a second one: the first pauses. Close the dashboard: silence.
- [ ] Hold the laser on a video in the file manager: the large preview plays after about a third of a second. Sweep over
      many: nothing starts. Go from one to the next, resting on each: nothing stutters, also with large pictures. With
      `RUST_LOG=halcyon_host=debug` the log has a line for each panel that took over 3 ms to prepare.
- [ ] Click a file in the file manager and point away from its menu: the menu goes. It stays while the laser is on it or on
      its way to it, and while a name is typed.
- [ ] All of it in SteamVR too, where the picture is an overlay of its own.

### The crop gizmo

Without a headset or a desktop: a host with `--features test-gizmo` and `--headless --fake-bridge --fake-aim` brings
objects for the files in `HALCYON_TEST_FILES` (separated by `:`). `aim dots:0`, `aim menu:0,3` and a click open the gizmo;
`aim crop:1,X,Y` is a place in its picture (0 to 1), `aim button:1,N` one of its buttons: 0 the large one below, 1 to 4
turn left, turn right and the two flips, 5 the switch. `HALCYON_GIZMO_OUT=DIR cargo test -p halcyon-host
cropper_gizmo_pictures -- --ignored` draws it from the front, and `cost_of_the_live_preview` with `--release` measures
what the live preview costs.
In the headset:

- [ ] Give it a photo, a panorama, a tall screenshot and a small icon: the pane stays easy to hold and to look at. When
      the picture is turned the pane takes its new shape, and stays where it is.
- [ ] What is kept seems to float a little in front of the darkened rest, for both eyes. Is that too much or too little?
- [ ] Pull corners and edges with the laser, by hand, and with one hand while the other holds the gizmo. Nothing jumps,
      also in a very thin picture, and the tools fade meanwhile.
- [ ] Pointed at or held, it has its tools: above it, below right, and the settings button beside it. On the way from the
      pane to the tools the laser doesn't lose them. Without a hand they go after a second and a half. Is that right?
- [ ] The tools are large enough for the laser at arm's length, and readable. They don't cover each other or what lies
      beside the gizmo.
- [ ] Shape and Format are in the settings, also with the thumbstick of the hand that holds it.
- [ ] While it is used, the large preview at the dashboard shows the result: the part, turned and flipped, with name, size
      in px and format. It follows while a handle is pulled, without a stutter, and gets sharp when that is let go. Files
      under the laser and in the sort gun are shown instead, and a second after the last hand it goes.
- [ ] Drag its input node to a picture in the file manager, also while it has one already: the page and the folders beside
      it stay free for as long as the wire is out. No object comes of it, and cropping works.
- [ ] The result looks like the preview, in each format, and the original is as it was.

### The photo printer

Without a headset: `python3 -B -m unittest discover -s scaffolds/comfy-printer/tests` and `cargo test -p halcyon-host
scaffolds_tests` use a stand-in for ComfyUI, and `cargo test -p halcyon-host deck_tests` tries the body's parts.
With a GPU, `HALCYON_GIZMO_OUT=DIR cargo test -p halcyon-host photo_printer_pictures -- --ignored` draws it as the headset
does, in every state and during a launch, and `cost_of_the_photo_printer -- --ignored --nocapture` measures it.

- [ ] Take the photo printer from the drawer on a profile without ComfyUI: the machine is dark, with an amber "?" in the window and the count, only Comfy is lit, and "Ask the agent" is open beside it.
- [ ] Press it with a cloud agent chosen: it looks for an installation, then asks whether to use one or set one up. Answer by voice.
- [ ] Drop ComfyUI's folder anywhere on the Comfy cartridge, then once more by a wire to its ring: the printer starts it and shows its models.
- [ ] The body looks right from the front, the side and above, in the hand too. Text is sharp and lies on its parts, and frames aren't late.
- [ ] It turns freely in the hand. Let go with its back to you, it turns around; seen from the side, it stays.
- [ ] Press each cartridge: it rises, and its callout opens on the left with a line to it. A second press, or another one, closes it. The small empty bay is as easy to hit.
- [ ] The menu button is easy to hit, and never Print by mistake.
- [ ] From where you stand, drag a folder out of the file manager with the trigger and let go with the laser on the printer: it is connected. The same with a folder held with the grip: its bay lights up, and letting go of the grip connects it.
- [ ] Print by button, and by holding A and speaking to it. A text file on the Prompt cartridge works too.
- [ ] The picture develops in the window (ComfyUI's preview), the tube fills and the number counts down.
- [ ] Each picture is shot out to the right within a second, never towards you, and is a file like any other then. It can be caught on its way.
- [ ] Several in a row lie over each other like cards and don't push the printer away. With things on its right, they land elsewhere.
- [ ] The slot, the bolt and the recoil feel right together.
- [ ] Choose another Shape with the menu button: the next print has it.
- [ ] Queue several, press the number, and take one out of the list.
- [ ] The prompt above a print is readable. "Change prompt" opens it; "Print again" prints the new one.
- [ ] Drag a print onto the Picture cartridge: the same settings, another seed.
- [ ] Open models and Open outputs open Files on the dashboard.
- [ ] Open web interface opens ComfyUI in the browser, and its window can be used in VR.
- [ ] Make a print fail (stop ComfyUI in the middle): the agent is offered, and hears of it only after a press.
- [ ] On SteamVR, which has no 3D body: the sheet with its flag, controls and queue still works, and pictures come out beside it.

## SteamVR headset checks

These checks need a headset and an already running SteamVR session. Build from
the repository root with `tools/build-host.sh`. For the first pass use
`target/host/release/halcyon-host --runtime openvr --fake-bridge`. Repeat with the
real GNOME extension by omitting `--fake-bridge`.

- [ ] Confirm the log identifies SteamVR, the headset GPU and the expected eye size. Check that the validation layer is enabled.
- [ ] Start hidden. Select the Halcyon tab, check its icon and message, then dismiss the SteamVR dashboard. Focus should return to Halcyon. Selecting the tab again while Halcyon is open should keep it open.
- [ ] Check right Index stick click, left Touch menu, left Vive application menu or left WMR menu, SteamVR rebinding, Enter and `halcyonctl toggle`. Turn and tilt your head before reopening. Placement should follow yaw only. Hiding should keep windows alive and hide every world overlay.
- [ ] Check a flat panel and three curved tiles against the fake grid. Verify upright text, uncropped edges, aspect, curvature towards the viewer, popup order, transparency and sRGB brightness. Resize and reopen windows repeatedly. Watch for stale textures.
- [ ] Hold the trigger on the bar under a floating window: it moves without a jump, the thumbstick tilts, pushes and pulls it, and it drops on a slot or a wrist. Pressing the trigger does not click anything behind the bar. Check a small window and two floating windows close together, on Monado and SteamVR.
- [ ] Drag a window over the main, side and floating slots. Each slot should show a soft outline (dim blue, green on the target, yellow over a window) that follows the curve without gaps at the corners, stays behind the carried window and fades out on release.
- [ ] Aim at panel centres and edges with both hands. Check alignment of the ring, laser, held pointer and click on the curved surface. Check trigger and A/X, B/Y, scrolling, grip, drag, haptics and the 0.8 second hold. Verify the play-space gesture leaves room setup unchanged.
- [ ] Check `halcyonctl stats`, including `frame_sync_timeouts`, and `halcyonctl context`. With Halcyon open, run `target/host/release/halcyonctl capture "${XDG_CACHE_HOME:-$HOME/.cache}/halcyon/steamvr-check"`. Verify both eyes and the local laser pass. Keep captures outside the checkout.
- [ ] In a game, check the games sub-dock, scene name, icon and focus changes. SteamVR Home and runtime processes should be absent. Compare blocking on and off with SteamVR experimental overlay input overrides enabled. Check releases, including when the dashboard takes focus.
- [ ] Exit Halcyon with `q` and Enter. Check overlay cleanup, restored windows and zero validation errors. When SteamVR itself next exits normally, verify Halcyon acknowledges quit and exits as well.
- [ ] With both runtimes available, confirm auto prefers Monado. With `--runtime openxr`, repeat the Monado checks above, including Home and OverGame transitions, system toggle, lasers, haptics, play-space grab, games and input blocking.

The independent Vulkan check needs a Vulkan 1.3 device and no headset. Run
`cargo test -p halcyon-host vulkan_transfer_and_layer_order -- --ignored`
with the Khronos validation layer installed.
