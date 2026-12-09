# InterCraft

A desktop tool for watching an LLM build a parametric CAD model, one feature at a time. It is not a CAD package. The model is a list of small build123d snippets, and the app rebuilds and redraws the part every time one of them changes.

> [!note]
> Status: version 0.1.0, Windows only. An LLM can edit the model from the built-in chat panel (API key, your own Claude Code or an OpenAI-compatible server) or from any MCP client. No release has been published yet. Build from source (below), or make the portable zip yourself.

## Install a release

A release is one portable zip. Unzip it anywhere and run `intercraft.exe`. It holds its own Python and geometry worker, so nothing else needs installing. Windows will say "Windows protected your PC" because the exe is not signed: choose More info, then Run anyway. The zip's `README.txt` says where your projects and settings are kept, and `THIRD-PARTY-NOTICES.txt` lists the software it is built from.

To check a program, run `intercraft-mcp.exe --self-test` from the folder. It builds a small block with the bundled Python and says so.

### Making the zip

```powershell
powershell -File dev\package.ps1
```

It builds the release programs, adds Python 3.11 (downloaded and checked against a pinned hash) and the packages in `worker/requirements.lock`, runs the self-test with nothing else on the path, and writes `dist\InterCraft-<version>-windows-x64.zip` and its SHA-256. It needs Rust and a 64-bit Python 3.11 with pip (`-Python path	o\python.exe` picks one). The GitHub workflow `Release` does the same for a version tag and leaves a draft release to publish by hand.

## Requirements

| Tool | Version used |
|---|---|
| Rust | 1.99 (stable, MSVC) |
| eframe / egui | 0.36.2 (wgpu 30) |
| egui_dock | 0.21.1 |
| ureq | 3.5 (HTTP client for the chat) |
| keyring | 4.2 (stores the API key) |
| Python | 3.11 |
| build123d | 0.13.0 |
| numpy | 2.4.6 |

## Setup

Create the Python environment once. It lives outside OneDrive so it does not sync.

```powershell
py -3.11 -m venv "$env:LOCALAPPDATA\InterCraft\venv"
& "$env:LOCALAPPDATA\InterCraft\venv\Scripts\python.exe" -m pip install -r worker\requirements.txt
```

Set `INTERCRAFT_PYTHON` if you want to use a different interpreter.

`worker
equirements.lock` lists the exact version of every package in that environment. Install from it instead when you want the same versions CI tests and audits.

If the repo sits in a synced folder (OneDrive, Dropbox), keep Cargo's build output outside it with a local `.cargo/config.toml` (not tracked by Git):

```toml
[build]
target-dir = "C:/Users/<you>/AppData/Local/InterCraft/target"
```

## Run

```powershell
cargo run                      # opens your last project (the example the first time)
cargo run -- path\to\project   # opens a specific project folder
```

The geometry worker takes about ten seconds to start the first time, because it has to load OpenCascade.

To see the live update, leave the app open and change a value in `examples/bracket/project.json` (for example `bore_d`) or edit one of the snippets. The part rebuilds when you save.

### New to CAD, or not

On first launch InterCraft asks whether you're new to CAD. You can change both choices later in Settings > Experience.

| Setting | What it changes |
|---|---|
| Explanations: Beginner, Standard or Expert | How much the model explains as it works, and how much the hover text on its actions says. Beginner explains every step and design term in plain words. Expert is terse: numbers and decisions only. |
| Design terms | Hover a step to see plain explanations of terms like fillet, boss, clearance hole or overhang. Not shown at Expert level. |
| Layout: Simple or Advanced | Simple keeps the chat and the 3D view to the front and hides code, file paths and raw parameter names. Parameters show the plain names the model gives them ("Bore diameter"), or the code name made readable ("Bore d"). Moving a part sits behind "Move part". Advanced shows everything. |

### Panels

| Panel | What it shows |
|---|---|
| Parts | Every part in the project, with its viewport colour, build status and volume. Click one to select it, click the eye to hide or show it, and right-click for Show only this, Show all, Rename, Duplicate, Lock, Unlock and Delete. Delete removes the selected part while the pointer is over the list. |
| Timeline | The steps of the selected part, oldest first. Each card shows why the step is there (the design reason the model gave), or the prompt that made it. Click a step to see the part as it was then, or Latest to go back. Right-click a step to move it earlier or later, rename it or delete it. |
| Brief | The project's design brief: what it is, how it will be made, key dimensions, decisions and open items. The model asks you about it for a new project and keeps it up to date. Edit brief changes it yourself. |
| Sketch | A drawing pad for rough, annotated sketches that go to the model with a chat message, in a tab beside the 3D view. See Sketching below. |
| Inspector | The selected step's design reason ("Why"), prompt, parameters and numbers (volume, change, size, faces, build time). Drag a number to change it and watch the part rebuild as you drag. It is saved when you let go, as one undo step. Click a number to type an exact value. "Why is it like this?" asks the model to explain the step in plain words, and right-clicking a part offers "Explain this part". Placement, at the top, moves and turns the selected part in the assembly the same way. Code shows the step's snippet. Edit it and press Apply (Ctrl+Enter) to save and rebuild, or Revert to drop the edit. |

### Menus

| Menu | What it does |
|---|---|
| File | New project (Ctrl+N), Open project (Ctrl+O), Import STEP, Open recent, Show project folder, Quit |
| Edit | Undo (Ctrl+Z), Redo (Ctrl+Y or Ctrl+Shift+Z), and History, which lists every change and jumps to any of them |
| Export | The selected part or all parts as STEP (exact, editable) or STL (for printing), into the project's `exports` folder |
| View | Fit to view, show or hide panels, Reset layout, theme (System, Dark, Light) |
| Settings | Chat provider, model, effort, API key and theme (Ctrl+,) |

New projects go in `Documents\InterCraft Projects` unless you pick another folder.

### Viewport controls

| Action | Input |
|---|---|
| Orbit | Middle drag, or left drag |
| Pan | Shift + middle or left drag, or right drag |
| Zoom | Scroll, or Ctrl + middle or left drag |
| No perspective (orthographic) | O, numpad 5, or the Ortho button |
| Look from the front, right or top | Numpad 1, 3 or 7 (Ctrl for the back, left or bottom) |
| Point the chat at a face, edge or corner | Alt + click (hold Alt to see what it will pick) |
| Close the dialog on top | Esc (a pin note being written is kept) |
| This list | The Help menu, or F1 |
| Menu for the part under the pointer | Right click (without dragging): select, ask about this, add a pin, measure from here, hide, show only this. On empty space: fit, orthographic, show all |
| Fit to view | Double click, or F |
| Measure | M, or the Measure button (Esc clears) |
| Show or hide edges | E |
| Hide or show the selected part | H |
| Section view | S, or the Section button |
| Fit check | The Fit check button |
| Print check | The Print check button |

### Measuring

Turn on Measure and click a corner, edge or face. Corners and edges snap when the cursor is close. One click describes what you picked (an edge's length, a circle's diameter and centre, a corner's position). A second click gives the distance between the two, the X, Y and Z offsets, and the angle when both are straight edges or flat faces. The numbers come from the CAD kernel, so they are exact for corners and edges. A point on a curved face comes from the mesh, which is within 0.05 mm.

### Sketching

The Sketch tab is a rough drawing pad for showing the model what you mean. It is not a CAD sketcher and nothing drawn on it becomes geometry. The model reads it and builds the part itself.

| Tool | How |
|---|---|
| Pen | Drag to draw freehand. |
| Line, Arrow, Rectangle, Circle | Drag from one point to the other. |
| Label | Click where the text should go, then type. |
| Dimension | Drag between two points, then type the size you want. Leave it empty to show the length as drawn. |
| Erase | Click something to remove it. |

There are six pen colours. Give a colour a meaning in the Colour key row (for example red for "cut away" and blue for "keep clear") and the key appears on the sketch as a legend. Right drag pans, scroll zooms and Backspace removes the last thing drawn.

**Draw over** puts a flat view of the model (top, front, right, back, left or bottom) behind the sketch at true scale, so you can mark up one of its faces. Sketch positions then match the model's own coordinates on that view.

**Attach to chat** adds the sketch to your next message. The model receives a picture of it and a written summary: which view it was drawn over, the colour key, every label and dimension, and the rough position of each shape. The summary means the labels and numbers still get through to a model that can't read images.

### Section view

Section cuts the model open with a plane across X, Y or Z. Drag the slider to move the plane and use Flip to cut away the other side. The cut face is filled and hatched in each part's colour, so walls, pockets and bores are easy to judge. Measuring ignores whatever has been cut away.

### Assemblies and the fit check

Each part has a placement: a position in mm and a rotation in degrees about X, Y and Z. Set it under Placement in the Inspector. Features never see the placement. A snippet always works in the part's own frame, so moving a part can't break it. Right-click a part to duplicate or rename it.

Fit check compares every pair of visible parts on the real CAD shapes. A pair either clashes, with the overlapping volume listed and drawn in red through the parts, or is clear, with the smallest gap listed. Hover a row to see where the gap is. The check runs again by itself after each change while its panel is open.

### Joints

A joint lets one part move against another. A hinge turns it about an axis (a lid, a door, a lever) and a slider moves it along one (a drawer, a carriage). The model adds them with `add_joint`: the part it is fixed to, the part that moves, the axis and the range. Joints can chain, so a latch on a hinged lid moves with the lid.

Each joint keeps its current position. Everything is shown there, and measuring and the fit check see that pose too, so the model can open a lid and check it clears the box. The moving part's placement is where it sits with its joint at 0. Exports always use that rest position, wherever a joint was left. The Inspector says which joint moves the selected part and where it is.

**Motion** (on the viewport toolbar once the project has a joint) lists every joint with a slider and draws each axis as a dashed line. Dragging a slider moves the parts straight away without rebuilding them, and letting go saves the new position as one undo step. **Play** sweeps a joint through its whole range and back without saving anything, which is a quick way to see a mechanism work. **Check** moves the joint through its range in steps on the real CAD shapes and says whether the parts it moves hit anything on the way: green with the closest gap when it moves freely, red with the clashing parts and the range where they clash when it doesn't. The model has the same check as `check_motion` and is told to run it after changing a joint or a moving part.

### Print check

Print check looks at the selected part the way a 3D printer will, with +Z up:

- **Thin walls** under 1.2 mm, about three widths of a 0.4 mm nozzle.
- **Round holes** under 2 mm, which tend to print rough or close up.
- **Overhangs** steeper than 45° that would need support.

Each problem is numbered on the part. **Ask why** sends it to the chat, so the model can explain why it matters and suggest a fix. The panel also gives a rough PLA weight, and it checks again after every change while it is open. The model has the same check as `print_check` and is told to run it before calling a printed part done.

### Importing STEP files

File > Import STEP (or the button under the parts list) copies the file into the project's `imports` folder and adds a part that starts from it. The import is step 1 on the timeline, and the model can add features on top of it: holes, pockets, fillets. Right-click a part to lock it as a reference (so the model designs around it but can't change it) or unlock it for editing.

If the file holds several bodies (an assembly from Fusion, Onshape or SolidWorks), InterCraft lists them and asks how to bring them in:

| Choice | What you get |
|---|---|
| Separate parts in a group | One part per body, named from the file, under a folder in the parts list. Each body keeps its place in the assembly and can be moved, put on a joint, fit checked or edited. Their files go in `imports/<group>/`. Up to 500 bodies. |
| One part | The whole file as a single part, as before. |

Sub-assemblies in the file become groups inside the import's group, so a printer's extruder stays together. An import is one colour, and the eye on a group's header hides or shows everything in it.

### Groups

Groups are folders in the parts list, and they nest. They only organise the list: grouping a part changes nothing about it.

- Right-click a part and choose **Move to group** to put it in a group. Type a new name, pick an existing group, or type a path such as `Printer/Extruder` to nest it.
- Right-click a group and choose **Rename or move group** to rename it or, with a path, put it inside another group. **Ungroup** moves its contents up one level and deletes nothing.
- The model has the same through `set_group` and `rename_group`.

Right-click a group to also:

- **Stand upright (Y up to Z up):** many CAD programs export with Y up, so a model can arrive lying on its back.
- **Turn 90° about Z**, or **Rest on the floor** (lowest point at Z = 0).
- Show only that group, rename it or delete it.

The group turns as one piece, joints included, and each action is one undo step. The model can do the same with `move_group`.

A big assembly can take a few minutes to read. Each body is kept as a quick binary copy next to its mesh, so the project opens in seconds after that. If the geometry worker runs out of memory, InterCraft restarts it and carries on with the other parts. A part that stops it twice is left out with a message, so the rest of the model still shows.

### Undo and history

Every change is recorded, whoever made it: you in the app, the chat panel, or an agent through MCP. Edit > Undo steps back one change and Edit > History jumps to any point, so a bad edit from the model costs nothing. Edits made in a text editor are kept too. Undo reverts them as one step instead of losing them.

The history lives in the project's `.intercraft/history` folder, one snapshot per change, up to the last 200. A deleted part's imported STEP file stays in `imports`, so undo can bring the part back.

## Driving it from an LLM

There are four ways in. All use the same tools, so the model behaves the same either way.

| Route | Who it suits | Billing |
|---|---|---|
| Chat panel with an API key | Anyone with an Anthropic API key | Your API account |
| Chat panel through Claude Code | Claude Pro or Max subscribers with Claude Code installed | Your subscription |
| Chat panel with an OpenAI-compatible server | OpenAI or OpenRouter accounts, or a local model in Ollama or LM Studio | That service, or nothing for a local model |
| MCP server from an agent app | People who work in Claude Code, Codex CLI, Gemini CLI or Cursor | Whatever that app uses |

### Built-in chat

1. Open Settings (the Settings menu, or the button at the top of the chat).
2. Choose what to use:
   - **Anthropic API key.** Paste a key and press Save. It is stored in the system credential store (Windows Credential Manager, macOS Keychain or Secret Service on Linux), never in a file. If `ANTHROPIC_API_KEY` is set, that is used instead. Pick a model and effort (Claude Opus 5.5 at high effort is the default).
   - **Claude Code (your subscription).** Needs Claude Code installed and signed in (run `claude` once in a terminal). InterCraft starts your own Claude Code in the background and shows its replies here. Pick a model or keep your Claude Code default.
   - **OpenAI-compatible server.** Set the server address (Pick lists OpenAI, OpenRouter, Ollama and LM Studio), type the model's id on that server, and save a key if the server needs one. Each server has its own saved key, so a key is never sent to a server it wasn't saved for. The address must be HTTPS unless the server runs on this computer. Tick "This model can read images" only for models that can, since that is what lets them use `view_model`. Small local models often struggle with tool calls, so expect better results from larger ones.
3. Describe the part. Enter sends, Shift+Enter starts a new line, Stop ends the reply.

**Pins** are short notes you stick on the model ("needs room for the cable here"). Right click a part and choose Add a pin here. A pin is a numbered dot that moves with its part; hover to read it, click to change or delete it. Pins the model hides from where you are looking are faded, and they are all listed under the parts list. Pins are saved in `pins.json` in the project folder (not part of undo), and `get_project` gives them to the model with where they sit, so it treats them like the brief.

**When something goes wrong** (a change that can't be saved, an export that fails), the reason shows at the top of the 3D view until you dismiss it, as well as in the status bar. After deleting a part, step, group or pin, an Undo delete button shows there for a little while. If a chat reply fails, Try again asks for it again without repeating your message or the tools that already ran.

**Next steps.** The model ends a finished reply with up to three short suggestions ("Add M4 mounting holes", "Run print check"). They show as buttons under the newest reply; click one to send it.

When the model (or anything outside the app, such as a Claude Code terminal or a text editor) changes the project, the parts it changed keep an orange outline of how they were, drawn through the model so a change hidden inside a part still shows. A small panel lists those changes and marks new parts: Keep closes it, Undo all takes back exactly what is listed, and Hide outline hides the outline for a moment. Making a change yourself keeps the listed ones and closes the panel, so Undo all can never take your own work. Deleted parts stay as an outline too. The outline is only in your view, never in the pictures the model takes.

While it works, a caption at the bottom of the 3D view says what it is doing in plain words (worded to your explanation level), and changes made from a Claude Code terminal get a caption too. In the chat you see its short notes between steps, each tool call with its result (green for built, red for failed), and the viewer follows the part being edited. Replies are formatted (headings, lists, tables, code). When a choice is genuinely yours, the model can ask with clickable options, and your pick goes back as your next message. The size of the last request and how much came from the prompt cache show under the buttons, with an estimate of what the last reply and the whole conversation cost:

- **Anthropic API:** worked out from Anthropic's list prices.
- **Claude Code:** Claude Code's own estimate, which on a Claude plan counts toward your usage limits rather than being billed per message.
- **OpenAI-compatible server:** worked out from the prices you enter in Settings. A local server shows as free.

These are estimates. Your provider's bill is the real figure.

The Claude Code session is locked down: no built-in tools (no shell or file editing), no other MCP servers, and only the InterCraft tools allowed. It runs in the project folder with your personal hooks and settings left out. InterCraft never reads your Claude login; the unmodified `claude` program signs in by itself. The conversation is a normal Claude Code session, so `claude --resume` can pick it up in a terminal.

> [!note]
> Anthropic does not allow third-party apps to offer claude.ai login or to route requests through someone else's subscription. Here each person runs their own Claude Code with their own sign-in, which the docs allow, but check Anthropic's current terms before publishing InterCraft.

Each message also tells the model which part you have selected, so "make the bore bigger" refers to the part you are looking at. To name another part, type `@` and a few letters: a list of matching parts and groups opens above the box (arrow keys to move, Enter or Tab to pick, Esc to close). Each part you mention goes to the model with its group, size and position, so it doesn't have to look it up. To point at something smaller, Alt + click a face, edge or corner in the 3D view: a reference such as `@RodBracket.face12` goes into the message, and the model gets that face's type, position, direction and size, numbered the way `inspect_part` and `measure` number them. "Put an M4 hole here @RodBracket.face12" needs no coordinates.

While a reply runs, the line under the box says what the model is doing ("Thinking… 12 s", "Running add_feature… 3 s"), and its thinking shows in the chat as grey notes. On the Claude Code route InterCraft asks Claude Code for thinking summaries, which it doesn't send otherwise.

To keep token use down, the model is told to ask questions only when a request is too vague to start, to update the brief at milestones rather than after every change, and to read the whole project once per conversation. When it writes the "why" for each step depends on your explanation level: as it goes for Beginner, once a part is settled for Standard, and not at all for Expert. Effort (in Settings) is the other big lever, since thinking at high effort costs more than any of these.

The chat is saved with the project, in `.intercraft/chat.json`, after every reply. Close the project or the app and the conversation is there when you open it again, and the model carries on with its context:

| Route | How the model gets its context back |
|---|---|
| Anthropic API, OpenAI-compatible server | The saved conversation is sent again. Pictures are left out to keep the file small, and the oldest turns go first if it grows past about 1.5 MB. |
| Claude Code | The same Claude Code session is resumed. If Claude Code no longer has it (cleared, or another computer), a new session starts with a written recap of the chat. |

The file holds the conversation only, never keys or settings. Long tool results are shortened in the copy you see. New chat sets it aside as `chat.previous.json`, and Bring it back restores it until you send a new message. Each project keeps its own chat.

To test the chat without an API key or any cost, run the mock server in `dev/mock_anthropic.py` and point the app at it with `INTERCRAFT_ANTHROPIC_URL`. The script's header explains how.

### MCP server (Claude Code and other agent apps)

This is the route for a Claude Pro or Max subscription, since subscriptions work in Claude Code but not as API keys. `intercraft-mcp` edits whichever project the viewer has open, so there is nothing to configure per project.

1. Start the viewer on a project: `cargo run -- projects\demo` (a new folder is fine, the first edit creates it).
2. Connect Claude Code:
   - Inside this repo, `.mcp.json` already lists the `intercraft` server. Run `claude` here and approve it.
   - To use it from any folder, register it once: `claude mcp add --scope user intercraft -- python "<repo>/dev/mcp_launcher.py"`. The chat panel has a button that copies this command with the right path.
3. Check `/mcp` shows `intercraft` as connected, then ask for a part, for example "make a 60 x 40 x 5 plate with four M4 holes".

`dev/mcp_launcher.py` builds the server and runs a copy of it, so a running server never blocks the next build. Pass a folder to pin the server to one project instead of following the viewer.

| Tool | What it does |
|---|---|
| `get_project` | A small project in full: every part, feature, snippet and build numbers. A big one (over 12 parts) as an outline: groups, and one line per part with its size and position |
| `add_part` | Creates an empty design part |
| `add_feature` | Adds one modelling step and builds it |
| `edit_feature` | Changes a feature's code, label or parameters |
| `set_param` | Changes one dimension |
| `move_feature` | Changes the order of a part's features |
| `delete_feature` | Removes a feature |
| `update_brief` | Replaces one section of the design brief |
| `delete_part` | Removes a design part (reference parts can only be removed by you) |
| `place_part` | Moves or turns a design part in the assembly |
| `move_group` | Moves or turns a whole group as one piece |
| `set_group` | Puts parts in a group (a path such as `Printer/Extruder`), or takes them out |
| `rename_group` | Renames a group, moves it inside another, or dissolves it |
| `get_part` | One part in full: steps, code and build numbers |
| `find_parts` | Lists parts by name or group, with size and position |
| `duplicate_part`, `rename_part` | Copies or renames a part |
| `fastener_info` | Real sizes for a metric screw from the ISO tables: clearance holes, tap drill, head, nut and heat-set insert hole |
| `add_standard_part` | Adds a real screw, nut, washer, heat-set insert or ball bearing as its own part |
| `print_check` | Thin walls, small holes and overhangs that would need support, with positions and a rough PLA weight |
| `check_fit` | Clashes (with volume) and clearances between parts |
| `add_joint`, `edit_joint`, `delete_joint` | Hinges and sliders between parts, and moving them to check a pose |
| `check_motion` | Sweeps a joint through its range and reports where its parts clash, or the closest gap if they don't |
| `view_model` | A picture of the model from the viewer: iso, front, back, left, right, top, bottom or your current view, optionally cut open or showing only some parts or groups. The six side views are drawn flat, like a drawing. With labels, each part gets a numbered marker and the answer says which number is which |
| `undo`, `redo` | Step back or forward through the project history |
| `inspect_part` | Faces, holes and circular edges of a part with exact sizes and positions, in its own frame or where it sits in the assembly |
| `nearby` | Gaps: every part within a few mm of a part or group, or every pair that touches (what is mounted to what). Exact, except where a thread, spring or gear tooth is involved: those are measured on the mesh and say how close the figure is |
| `measure` | Exact distance, angle, length or diameter between faces, edges, corners and points |
| `export_part` | Writes STEP and STL to the project's `exports` folder |

Every edit returns a build report (volume, volume change, size, errors), so the LLM can check its own work with numbers. With `view_model` it can also look at the result, which catches mistakes numbers miss, such as a hole on the wrong face. The picture is drawn by the open viewer without changing your own view, so that tool needs the viewer running. A feature that fails to build stays saved and shows red in the app until it is fixed.

In a big assembly the model works mostly from numbers, which cost far less than pictures and are exact:

1. `get_project` gives an outline: groups, and one line per part with its size and centre.
2. `find_parts` and `get_part` fetch the parts it needs by name or group.
3. `nearby` says what is within a few mm of a part, or what touches what.
4. `inspect_part` with `in_assembly` gives a part's holes and faces where they actually sit, so a new mount can line up with them.
5. When a picture is needed, `view_model` can show just a group and number each part, so the model can tie what it sees to part names.

Other MCP clients (Codex CLI, Gemini CLI, Cursor) use the same command: `python <repo>/dev/mcp_launcher.py` as a stdio server.

## How a project is stored

A project is a folder with a `project.json` and one Python snippet per feature.

```
examples/bracket/
  project.json            parts, feature order, labels, prompts, parameters, joints
  brief.md                the design brief, in Markdown
  .intercraft/history/    undo snapshots (not needed to share the project)
  .intercraft/view/       picture requests from the model, removed once answered
  RodBracket/
    010_base.py
    020_bore.py
    ...
```

Each snippet is build123d code that reads and reassigns `part`. Its parameters arrive in `p`. All lengths are in mm. Snippets can also call `standard_part(kind, size, length)` for a real screw, nut, washer, insert or bearing, and `clearance_hole(size, fit)` for an ISO clearance hole diameter. Both come from the bd_warehouse tables.

```python
bore = Rot(90, 0, 0) * Cylinder(p["bore_d"] / 2, 100)
part = part - bore
```

## How it fits together

<div style="width:70%">

```mermaid
flowchart LR
    F[project.json + snippets] --> C[core: project model]
    C --> A[app: egui + wgpu]
    A -- feature list --> G[geo: worker client]
    G -- JSON lines --> W[worker.py: build123d]
    W -- mesh file + report --> G
    G -- events --> A
    L[LLM client] -- MCP tools --> M[mcp: intercraft-mcp]
    M --> T[tools: shared tool host]
    A -- chat panel --> LL[llm: provider client]
    LL --> T
    T -- writes --> F
```

</div>

| Folder | Purpose |
|---|---|
| `crates/core` | Project model and loading |
| `crates/geo` | `GeometryBackend` trait and the Python worker client |
| `crates/app` | Window, docked panels and the 3D viewport |
| `crates/tools` | The editing tools and model guide, shared by the chat panel and the MCP server |
| `crates/llm` | Provider-neutral chat interface, with clients for the Anthropic API, Claude Code and OpenAI-compatible servers |
| `crates/mcp` | MCP server that exposes the tools |
| `worker` | Runs the snippets, caches each step, writes meshes and reports |

The worker caches the shape after every feature. Changing one feature only rebuilds from that feature onwards.

> [!warning]
> Snippets are Python written by a model or by whoever made the project. They run in a sandbox (no imports, file access or Python internals), with a 4 GB memory cap and a 60 second limit per step, but it is not full OS isolation. Only open projects you trust. See [docs/security-review.md](docs/security-review.md) for the full review.

## Tests

```powershell
cargo test --workspace
& "$env:LOCALAPPDATA\InterCraft\venv\Scripts\python.exe" -m unittest worker/test_sandbox.py worker/test_mesh.py worker/test_proximity.py
```

The suites include stress tests for both chat routes (a fake Messages API and a fake `claude`), sandbox escape attempts, and tool tests that use the real geometry worker. Those skip themselves when the Python environment isn't set up.

Every push and pull request runs both suites on Windows in GitHub Actions, together with `cargo audit` and `pip-audit` on the dependencies. The audits also run every Monday.

## Roadmap

Done:

1. Viewer with live rebuild from files
2. Tool API and MCP server so an LLM can drive it
3. Built-in chat panel with the Anthropic API or your own Claude Code
4. Menus, project navigation, rich text and choice questions
5. STEP import, edge display, measuring tool, and inspect and measure tools for the model
6. Undo and history, hiding and deleting parts and steps
7. Editing parameters in the Inspector with a live preview
8. Section view, part placement, rename and duplicate, fit check, and pictures for the model
9. Reordering, renaming and editing the code of steps, and CI
10. OpenAI-compatible chat (OpenAI, OpenRouter, Ollama, LM Studio)
11. Sketch panel: rough annotated sketches, drawn on a blank grid or over a view of the model, sent to the model with a message
12. Design brief, a "why" for every step, a glossary, explanation levels and a simple layout
13. Standard parts, real fastener sizes and a print check
14. Joints, motion playback and a motion clash check
15. STEP assemblies split into parts, nested groups, and an outline of big projects for the model
16. Chat history kept with the project
17. Tools for finding your way round an assembly: `find_parts`, `nearby` and numbered pictures
18. A full test plan ([docs/test-plan.md](docs/test-plan.md)), run against a 173-part 3D printer assembly

Next:

- A faster single move of a whole assembly (the worker re-places every part, about 10 s for 173 parts, while the view moves at once)
- Carrying on after the graphics device is lost (bug B-7 in the test plan)
- Clearing old files out of the build cache, which only grows
- The real model scenarios in the test plan (M-01 to M-07)
- Sketching over any face picked in the 3D view, not only the six standard views
- OS-level isolation for the geometry worker
- Memory cap and stuck-build watchdog on macOS and Linux
- Before and after overlay
