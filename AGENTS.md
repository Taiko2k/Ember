# Underworld

(Instructions for coding agents.)

Underworld is an app-centric VR dashboard for GNOME on Monado.
Design and features: see `CONCEPT/`.

## Independence rule
All code is original. Never copy or paraphrase source code from other projects whose licences don't allow it (for example copyleft code).
Work only from `CONCEPT/`, public specs (OpenXR, Vulkan, PipeWire, Mutter D-Bus) and crate docs.
The GNOME extension in `gnome-extension/` is the user's own code and may be used freely.

## Layout
- `spikes/` — phase 0 throwaway experiments, each with a RESULT.md
- `crates/` — the real app (from phase 1)

## Testing
Monado is the primary runtime. SteamVR is also supported, through OpenVR overlays (built in by default; the host picks whichever runtime is running, Monado first). Never start, stop or restart a monado-service or SteamVR you did not start.

## Privacy: nothing personal in the project folder
The project folder is meant to be shared. Never write private information into it: no personal data, window titles, transcripts, conversation content, screenshots or eye captures, logs, tokens, and no absolute paths to the user's home directory or files (use paths relative to the repository, or `$HOME`/XDG variables in code and docs).
Exception: showcase images the user chooses for the README (in `data/branding/`). Point out any personal details they show (usernames, hostnames, window text) before adding one.
Anything user-specific belongs in the XDG user folders, under an `underworld` subfolder:
- user data (models, saved layouts, history, captures you need to keep): `$XDG_DATA_HOME/underworld` (default `~/.local/share/underworld`);
- settings: `$XDG_CONFIG_HOME/underworld` (default `~/.config/underworld`);
- logs and state: `$XDG_STATE_HOME/underworld` (default `~/.local/state/underworld`);
- temporary files and throwaway captures: `$XDG_CACHE_HOME/underworld` or `$XDG_RUNTIME_DIR`.
Code you write must follow the same rule: it reads and writes user files only in those locations, never in the repository.
