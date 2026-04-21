'use strict';
const vscode = require('vscode');

// Matches any declaration that binds a name: stream foo, operation bar, model baz, etc.
const DECL_RE = /^\s*(?:stream|status|operation|goal|process|task|mode|fragment|type|model)\s+([a-zA-Z_][a-zA-Z0-9_]*)/;

/**
 * Search `lines` for a declaration of `word`. Returns the Position of the
 * name token, or null if not found.
 */
function findInLines(lines, word) {
    for (let i = 0; i < lines.length; i++) {
        const m = lines[i].match(DECL_RE);
        if (m && m[1] === word) {
            // col = offset within the line where the name starts
            const col = m.index + m[0].length - m[1].length;
            return new vscode.Position(i, col);
        }
    }
    return null;
}

class AsdfDefinitionProvider {
    async provideDefinition(document, position, _token) {
        const wordRange = document.getWordRangeAtPosition(
            position,
            /[a-zA-Z_][a-zA-Z0-9_]*/
        );
        if (!wordRange) return null;
        const word = document.getText(wordRange);

        // 1. Current document first (fastest)
        const localLines = document.getText().split('\n');
        const localPos = findInLines(localLines, word);
        if (localPos) return new vscode.Location(document.uri, localPos);

        // 2. Other .asdf files in the workspace (capped at 100 for speed)
        const uris = await vscode.workspace.findFiles('**/*.asdf', null, 100);
        for (const uri of uris) {
            if (uri.fsPath === document.uri.fsPath) continue;
            try {
                const bytes = await vscode.workspace.fs.readFile(uri);
                const fileLines = Buffer.from(bytes).toString('utf8').split('\n');
                const filePos = findInLines(fileLines, word);
                if (filePos) return new vscode.Location(uri, filePos);
            } catch {
                // skip unreadable files silently
            }
        }

        return null;
    }
}

function activate(context) {
    context.subscriptions.push(
        vscode.languages.registerDefinitionProvider('asdf', new AsdfDefinitionProvider())
    );
}

function deactivate() {}

module.exports = { activate, deactivate };
