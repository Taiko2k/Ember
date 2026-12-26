# Comfy printer

A small photo printer to hold. Give it a prompt, by voice, by typing or from a text file, and it prints the picture. [ComfyUI](https://docs.comfy.org) on this computer makes it.

## Using it

- **Prompt:** type it, connect a text file (`.txt`, `.md`, up to 64 KB), or hold `A` and speak, which prints at once. A connected file is read again for every print. It also prints without a prompt: whatever the model comes up with.
- **Model:** choose one from the list, or connect a model file. Without a choice it is the model used last, or else the first one the printer can use.
- **Print** uses the prompt and model of that moment. Pressing it again queues another picture. Every picture gets a new random seed. If there is no model, the printer says so.
- While it works, the picture develops behind the window, as ComfyUI shows it so far, and the glass tube fills. If ComfyUI shows nothing of it, there is a neutral effect instead. The finished file is shot out of the slot on the right.
- There can be several printers, each with a model and prompt of its own. Putting a printer away cancels its pictures that aren't finished.
- Cancelling takes the picture out of ComfyUI's queue, or stops it if it is being made right now. Other people's and programs' jobs are never touched.
- **Graph:** connect a PNG made with ComfyUI, and the printer uses its workflow, model and prompt, each time with a new seed. Prompt and model can still be changed. Without the picture, the printer has its own settings again.
- **Shape,** in the printer's settings: square, portrait or landscape, in a size that suits the model. A new printer has the one chosen last. A connected picture keeps its own size.
- **The queue:** the number on the printer shows how many pictures are left. Press it for the list, each picture with its prompt, how far it is and a button that takes it out. It opens by itself when a print fails.
- **The prompt stays on the print,** above it. **Change prompt** in the print's menu opens it in a text box, and **Print again** prints the new one with the same workflow.
- **Open folder, Open models** and **Open outputs,** in the printer's menu, show ComfyUI's folders in Files on the dashboard, if it is certain where they are.
- While ComfyUI loads a model from this computer, the printer shows how far it is. ComfyUI doesn't say, so it goes by how much of the files has been read.
- **Open web interface,** in the same menu, opens ComfyUI's own page in your browser, and starts ComfyUI first if it has to.

## Models

The printer picks a simple graph by the kind of model. It has graphs for:

- checkpoints, which have everything in one file: Stable Diffusion 1.5, 2, 3 and XL, and FLUX.1;
- models in separate files: FLUX.1, Z-Image, Qwen-Image and Anima. Their text encoder and decoder have to be in ComfyUI too; the printer picks them by name and says which is missing.

It goes by the file's name, or by what the file says about itself, or by what is in it if ComfyUI is on this computer. Models it has no graph for, such as those for video or for editing, are marked "can't print". For a checkpoint it doesn't recognise it assumes SDXL, and for a Z-Image model that doesn't say which it is the turbo one, and offers to choose the type.

A **model file** that is connected is looked up among ComfyUI's models. If it isn't there and the printer knows ComfyUI's folder, it offers to put a link there: the file isn't copied or moved, and nothing is overwritten. It never links a `.ckpt` file, because those can contain program code. If a file can't be used, the printer says why and keeps what was set.

## Finding ComfyUI

The printer looks for the ComfyUI it knows, then for one on port 8188 of this computer. If the installation it knows isn't running, it starts it.

If there is none, it shows a question mark and asks for the **ComfyUI environment**. Connect the folder ComfyUI is in; one just above or inside it also works. The printer remembers it and starts ComfyUI, reachable from this computer only, with the installation's own virtual environment if it has one. It changes nothing in the installation, except for model links you agreed to.

**Ask the agent** is for when there is no ComfyUI yet: the chosen agent looks for one on this computer, then asks whether to use that or set up a new one, and asks again before it downloads anything. When it is done, it leaves the place in `environment.json` in the scaffold's data folder, where the printer finds it. The local agent can't do this yet; choose another one.

If ComfyUI doesn't start, or a print fails, the printer says so and offers to ask the agent. Nothing goes to the agent before you press the button. After you said no to a failed start it isn't offered again, unless ComfyUI has worked in between.

A ComfyUI that the printer started ends with it. With systemd it runs as an app of its own, so if the computer runs out of memory, only ComfyUI is ended, and not the VR session with it. One that was already running is left alone.

**On another computer:** write its address into `settings.json` in the scaffold's data folder while Halcyon isn't running:

    {"address": "http://192.168.1.20:8188"}

Prompts then go to that computer, without encryption unless the address starts with `https`.

## Pictures made with ComfyUI

PNGs with a ComfyUI workflow in them get up to three more items in their menu:

- **Regenerate** makes the picture again with the same workflow and new seeds, on the printer that made it, or else on the one used last. It works without a printer, too.
- **Change prompt** makes it again with another prompt, if the workflow shows for certain where the prompt is.
- **Create printer** makes a new printer with the picture's workflow, model and prompt. The prompt can be changed if the workflow shows for certain where it is; otherwise the printer says so. Another model of the same kind is put into the same workflow; one of another kind gets the printer's own graph.

A workflow can come from anyone. If it uses add-ons (custom nodes, or nodes that call paid services), the printer asks before it runs them. Outputs of the workflow other than saved pictures are left out.

## Good to know

- ComfyUI also keeps each picture in its own output folder, named `Halcyon_…`. Prompts are stored inside the pictures.
- The printer keeps `settings.json` in its data folder: the installation's folder, the last model and shape, and types chosen for models. The workflow of a printer made from a picture is kept there too, in `printers/`, readable only by you, until that printer is put away. Leftovers are deleted after a week.

## Files

The printer asks ComfyUI for its quick previews (`latent2rgb`) with each print; ComfyUI's own setting for them stays as it is.

`main.py` speaks Halcyon's protocol, `finder.py` and `install.py` find and start ComfyUI, `keeper.py` ends it with the printer, `comfy.py` and `ws.py` talk to it, `models.py` and `workflows/` hold the kinds of model and their graphs, `workflow.py`, `png.py` and `origins.py` handle workflows from pictures, `modelfile.py` handles connected model files.

The tests use a stand-in for ComfyUI and need nothing installed:

    python3 -B -m unittest discover -s scaffolds/comfy-printer/tests
