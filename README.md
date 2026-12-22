# trame-notebook-cells

A notebook plugin for [Trame](https://github.com/Andarius/trame): pages hold Python code cells that run on a Jupyter kernel.

![notebook cells](docs/notebook-cells.gif)

- **Cells**: a CodeMirror editor, SQL highlighted inside Python strings, an optional import of your PyCharm keymap, and Jupyter command mode (Esc, a/b, dd, j/k, Enter, ⇧⏎, Ctrl+⏎, ii). Outputs are stored in nbformat shapes, so cells convert to and from `.ipynb`.
- **Editor help, PyCharm style**: ruff inspections over all cells read as one notebook (errors and warnings underlined, unused names dimmed), parameters shadowing a notebook name, imports the kernel cannot find, the leading imports folded to `import ...`. From the running kernel: completion, quick doc (Ctrl+Q, F1, hover) and parameter info (Ctrl+P). Reformat (Ctrl+Alt+L) and optimize imports (Ctrl+Alt+O) run ruff. Each cell shows its last run time, measured by the kernel, and a live clock while it runs.
- **Outputs**: pandas tables render as a grid (shape, sortable headers, text left and numbers right, a row filter). Plotly figures draw interactively, themed like the page (plotly.js from jsDelivr). Matplotlib and seaborn figures come out retina, and a `trame` style in the page's colours is opt-in: `plt.style.use("trame")` or `sns.set_theme(style="ticks", rc=plt.style.library["trame"])`.
- **Kernel bar** (sticky): kernel picker, Run all / Stop, Restart, Clear outputs, Variables (the kernel's names, types, shapes, values), Export HTML, Import .ipynb.
- **Project kernels**: a wizard that writes a kernel spec running `uv run --directory <folder> [--python X] --with ipykernel --with …`. It reads the folder's `pyproject.toml`, lists the Pythons uv knows about and fetches package versions from PyPI.

## Use

It runs as its own program beside Trame v0.50.0 or later. With a Trame checkout at `../trame` (or `TRAME`), `npm ci` done in its `app/web`, and Trame running:

```bash
just install          # build, install and start it; reload Trame's page for the frontend
just install --fast   # quicker build, for trying a change
```

To update, `git pull` and run `just install` again: Trame keeps running. If the new version does not start, the previous one is put back and the command says why. Trame's "Update now" does not update this plugin. More in Trame's [plugin docs](https://andarius.github.io/trame/plugins/).

It can also be compiled into Trame. List this repo's path relative to the checkout (here `~/Projects/trame-notebook-cells` next to `~/Projects/trame`):

```bash
echo '{ "plugins": ["../trame-notebook-cells"] }' > plugins.local.json
just plugins   # composes src/mod.rs into trame-local and web/ into the plugins bundle
just dev       # or rebuild and restart your Trame build
```

Enable the plugin under Plugins: with no server URL set, it runs its own Jupyter server (`uv tool run --from jupyter-server --with ipykernel`, on a free localhost port with a random token) while it is on. The server stops when the plugin is turned off, updated or ends for any reason. To use your own server instead (`jupyter lab --no-browser`), paste its URL and token in the plugin's settings. "/code" in a page adds a cell. While the plugin is off, cells keep showing their source and outputs.

The backend talks to the Jupyter server (REST and kernel WebSockets) and to PyPI when the wizard looks up a package. Inspections, reformat and optimize imports run `ruff` (from PATH, `~/.local/bin`, `~/.cargo/bin`, else `uv tool run ruff`) on the cells' text; completion, docs, variables and the import check ask the running kernel and never start one. Project kernels write kernel specs under `~/.local/share/jupyter/kernels/trame-<name>`, so they need the Jupyter server on the same machine. The PyCharm import reads your IDE's keymap files and never writes them. Cells are page blocks: they sync like the rest of the page.

`src/mod.rs` is the backend (it reaches Trame only through `crate::plugins::api`: the `trame-plugin` crate in `src/main.rs`, Trame itself when compiled in); `web/index.ts` is the frontend (via `@trame/web-api`). CodeMirror and Lezer come from Trame's `app/web/package.json`.

A cell has two editors: `CodeMirrorEditor.tsx` in the browser and `NativeEditor.tsx` in the desktop app, which has no DOM and brings its own `CodeInput`. What they ask the kernel is in `cell-help.ts` and `api.ts`. A run is one WebSocket (`/execute`), so its output shows while the cell runs in both.

## Test

The plugin uses Trame's own gates. `TRAME` points at the Trame checkout (default `../trame`), with the plugin composed into it:

```bash
just hooks   # pre-commit runs `just lint`
just lint    # rustfmt (Trame's rustfmt.toml), oxlint (Trame's .oxlintrc.json), bun tests (import boundary, version, analysis, tables, cell help)
just check   # lint, then the Rust unit tests as its own program and compiled into Trame, clippy and the web typecheck
```

The web side uses Trame's components (`Button`, `TextInput`, `Field`, `ErrorNote`, `Modal`, `Popover`, `MenuRow`) from `@trame/web-api` rather than its own styles.

## Release

Bump `VERSION` in `version.ts` and `src/mod.rs`, and `version` in `Cargo.toml`, merge, then push a matching tag (`git tag v0.2.0 && git push origin v0.2.0`). The release workflow refuses a tag that differs from `VERSION` and publishes a GitHub release with generated notes; Trame then shows "Update available" for older installs.
