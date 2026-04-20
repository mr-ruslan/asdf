# ASDF Language — VS Code Extension

Syntax highlighting for [ASDF](../docs/GRAMMAR.md) (Active-knowledge Status-driven Data Flow) `.asdf` files.

## Features

- Full syntax highlighting for all ASDF keywords, types, operators, and literals
- **UI position comments** (`#@ui ...`) rendered in grey — nearly invisible so they don't clutter the view
- **Embedded language highlighting** inside inline code blocks — Python, Shell, Rust, JavaScript, and TypeScript are highlighted using their own grammars automatically
- String interpolation highlighting inside `"..."` strings
- Auto-closing brackets, block comment toggling (`/* */`), and correct word boundaries

## Installation

### Option A — Install from VSIX (recommended)

Requires [`vsce`](https://github.com/microsoft/vscode-vsce):

```sh
cd vscode-asdf
npm install -g @vscode/vsce   # one-time
vsce package                  # produces asdf-language-0.1.0.vsix
```

Then in VS Code:

1. Open the Command Palette (`Ctrl+Shift+P` / `Cmd+Shift+P`)
2. Run **Extensions: Install from VSIX...**
3. Select the generated `.vsix` file

### Option B — Symlink for development

Copy or symlink this folder into your VS Code extensions directory:

```sh
# Linux / WSL
ln -s "$(pwd)/vscode-asdf" ~/.vscode/extensions/asdf-language

# macOS
ln -s "$(pwd)/vscode-asdf" "$HOME/.vscode/extensions/asdf-language"

# Windows (PowerShell, run as Admin)
New-Item -ItemType Junction -Path "$env:USERPROFILE\.vscode\extensions\asdf-language" -Target (Resolve-Path .\vscode-asdf)
```

Then restart VS Code (or run **Developer: Reload Window** from the Command Palette).

### Option B — Symlink for development (WSL)

If you are running VS Code on Windows with the Remote-WSL extension, install into the **Windows** extensions folder instead:

```sh
ln -s "$(pwd)/vscode-asdf" "/mnt/c/Users/$USER/.vscode/extensions/asdf-language"
```

## Embedded Language Highlighting

Inline code blocks automatically use the syntax highlighter of the declared backend, provided the corresponding VS Code language extension is installed:

| Backend keyword | Language | Required extension |
|---|---|---|
| `python` | Python | [Python](https://marketplace.visualstudio.com/items?itemName=ms-python.python) |
| `sh` | Shell | built-in |
| `rust` | Rust | [rust-analyzer](https://marketplace.visualstudio.com/items?itemName=rust-lang.rust-analyzer) |
| `js` / `javascript` | JavaScript | built-in |
| `ts` / `typescript` | TypeScript | built-in |

Only the default `{:...:}` delimiter is supported for embedded highlighting. Custom delimiters (e.g. `name>{:+...+:}<name`) will not trigger embedded highlighting but the surrounding ASDF code remains highlighted correctly.

## UI Position Comments

Comments starting with `#@` are used by the ASDF runtime to persist UI node positions. They look like:

```
stream raw_temperature: Float  #@ui pos:346,0
```

These are rendered in a muted grey (`#666666`) so they blend into the background and do not distract during editing.

### Changing the colour

Add this to your VS Code `settings.json` (`Ctrl+,` → open JSON):

```json
"editor.tokenColorCustomizations": {
    "textMateRules": [
        {
            "scope": "comment.line.ui-position.asdf",
            "settings": {
                "foreground": "#444444"
            }
        }
    ]
}
```

Use any hex colour. To make them fully invisible, set `"foreground"` to your editor background colour.
