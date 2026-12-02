'use strict';

const vscode = require('vscode');
const { LspClient } = require('./lspClient');

const sessions = new Map();
const selector = { scheme: 'file', language: 'rift' };

function position(p) {
    return { line: p.line, character: p.character };
}

function range(r) {
    return new vscode.Range(r.start.line, r.start.character, r.end.line, r.end.character);
}

function edit(e) {
    return vscode.TextEdit.replace(range(e.range), e.newText);
}

function activate(context) {
    const diagnostics = vscode.languages.createDiagnosticCollection('rift');
    const output = vscode.window.createOutputChannel('Rift');
    context.subscriptions.push(diagnostics, output);

    function publish(method, params) {
        if (method === 'window/logMessage') output.appendLine(params.message);
        if (method !== 'textDocument/publishDiagnostics') return;
        const uri = vscode.Uri.parse(params.uri);
        const doc = vscode.workspace.textDocuments.find(d => d.uri.toString() === uri.toString());
        if (doc && params.version !== undefined && doc.version !== params.version) return;
        diagnostics.set(uri, params.diagnostics.map(item => {
            const diagnostic = new vscode.Diagnostic(range(item.range), item.message, item.severity - 1);
            diagnostic.code = item.code;
            diagnostic.source = item.source;
            return diagnostic;
        }));
    }

    function session(doc) {
        if (!vscode.languages.match(selector, doc)) return;
        const folder = vscode.workspace.getWorkspaceFolder(doc.uri);
        if (!folder) return;
        const root = folder.uri.fsPath;
        if (!sessions.has(root)) {
            const executable = vscode.workspace.getConfiguration('rift', folder.uri).get('serverPath');
            const client = new LspClient(executable, root, publish, error => {
                output.appendLine(error.message);
                vscode.window.showErrorMessage('Rift: ' + error.message + '. Check rift.serverPath and reload the window.');
            }, text => output.append(text));
            sessions.set(root, { client, ready: client.initialize() });
        }
        return sessions.get(root);
    }

    // Capture the text and version during the event, before initialization can yield.
    function notify(doc, method, fields = {}, documentFields = {}) {
        const s = session(doc);
        if (!s) return;
        const params = { textDocument: { uri: doc.uri.toString(), ...documentFields }, ...fields };
        s.ready.then(() => s.client.notify('textDocument/' + method, params))
            .catch(error => output.appendLine(error.message));
    }
    function open(doc) {
        if (doc.languageId === 'rift') notify(doc, 'didOpen', {}, {
            languageId: 'rift', version: doc.version, text: doc.getText()
        });
    }
    const workspace = vscode.workspace;
    context.subscriptions.push(
        workspace.onDidOpenTextDocument(open),
        workspace.onDidChangeTextDocument(({ document, contentChanges }) => {
            if (document.languageId === 'rift' && contentChanges.length) {
                notify(document, 'didChange', { contentChanges: [{ text: document.getText() }] },
                    { version: document.version });
            }
        }),
        workspace.onDidSaveTextDocument(doc => {
            if (doc.languageId === 'rift') notify(doc, 'didSave', { text: doc.getText() });
        }),
        workspace.onDidCloseTextDocument(doc => notify(doc, 'didClose'))
    );
    workspace.textDocuments.forEach(open);

    async function request(doc, method, fields = {}) {
        const s = session(doc);
        if (!s) return;
        await s.ready;
        return s.client.request('textDocument/' + method, { textDocument: { uri: doc.uri.toString() }, ...fields });
    }
    const languages = vscode.languages;
    context.subscriptions.push(
        languages.registerHoverProvider(selector, {
            async provideHover(doc, p) {
                const result = await request(doc, 'hover', { position: position(p) });
                if (result) return new vscode.Hover(new vscode.MarkdownString().appendText(result.contents.value));
            }
        }),
        languages.registerDefinitionProvider(selector, {
            async provideDefinition(doc, p) {
                const result = await request(doc, 'definition', { position: position(p) });
                if (result) return new vscode.Location(vscode.Uri.parse(result.uri), range(result.range));
            }
        }),
        languages.registerCodeActionsProvider(selector, {
            async provideCodeActions(doc, selection, context) {
                const results = await request(doc, 'codeAction', {
                    range: { start: position(selection.start), end: position(selection.end) },
                    context: { diagnostics: [], only: context.only && [context.only.value] }
                });
                return results?.map(result => {
                    const action = new vscode.CodeAction(result.title, vscode.CodeActionKind.QuickFix);
                    action.edit = new vscode.WorkspaceEdit();
                    for (const [uri, edits] of Object.entries(result.edit.changes)) {
                        action.edit.set(vscode.Uri.parse(uri), edits.map(edit));
                    }
                    return action;
                });
            }
        }, { providedCodeActionKinds: [vscode.CodeActionKind.QuickFix] }),
        languages.registerDocumentFormattingEditProvider(selector, {
            async provideDocumentFormattingEdits(doc, options) {
                return (await request(doc, 'formatting', { options }))?.map(edit);
            }
        }),
        languages.registerDocumentSymbolProvider(selector, {
            async provideDocumentSymbols(doc) {
                return (await request(doc, 'documentSymbol'))?.map(s =>
                    new vscode.DocumentSymbol(s.name, '', s.kind - 1, range(s.range), range(s.selectionRange)));
            }
        })
    );
}

async function deactivate() {
    await Promise.allSettled([...sessions.values()].map(s => s.client.shutdown()));
    sessions.clear();
}

module.exports = { activate, deactivate };
