//! Check the editor files and run the same stdio client that the extension uses.

mod common;

use std::path::Path;
use std::process::Command;

fn node(args: &[&str]) {
    let output = Command::new("node")
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("editors/vscode"))
        .args(args)
        .output()
        .expect("run Node.js for the Rift editor tests");
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn extension_files_and_language_rules() {
    node(&["--check", "extension.js"]);
    node(&["--check", "lspClient.js"]);
    node(&[
        "-e",
        r##"
const assert = require('node:assert/strict');
const fs = require('node:fs');
const json = path => JSON.parse(fs.readFileSync(path, 'utf8'));
const p = json('package.json');
assert.equal(p.name, 'rift-lang');
assert.equal(p.displayName, 'Rift');
assert.match(p.description, /VS Code and Grok Build/);
assert.match(p.engines.vscode, /\^1\.\d+\.\d+/);
assert.deepEqual(p.activationEvents, ['onLanguage:rift']);
assert.equal(p.main, './extension.js');
assert.deepEqual(Object.keys(p.dependencies ?? {}), []);
const c = p.contributes;
assert.equal(c.configuration.properties['rift.serverPath'].default, 'rift');
const [language] = c.languages;
assert.equal(language.id, 'rift');
assert.ok(language.extensions.includes('.rift'));
const config = json(language.configuration);
assert.equal(config.comments.lineComment, '//');
const [docComment] = config.onEnterRules;
assert.ok(new RegExp(docComment.beforeText).test('    /// Text'));
assert.equal(docComment.action.appendText, '/// ');
for (const [open, close] of [['(', ')'], ['[', ']'], ['{', '}']]) {
    for (const pairs of [config.brackets, config.autoClosingPairs, config.surroundingPairs]) {
        assert.ok(pairs.some(pair => (pair.open ?? pair[0]) === open && (pair.close ?? pair[1]) === close));
    }
}
const inc = new RegExp(config.indentationRules.increaseIndentPattern);
assert.ok(inc.test('if true { // body'));
assert.ok(!inc.test('  // {'));
assert.ok(!inc.test('  return "{"'));
assert.ok(new RegExp(config.indentationRules.decreaseIndentPattern).test('  }'));
const [entry] = c.grammars;
assert.equal(entry.language, language.id);
const g = json(entry.path);
assert.equal(g.scopeName, 'source.rift');
assert.equal(entry.scopeName, g.scopeName);

function check(rule) {
    for (const key of ['match', 'begin', 'end']) {
        if (rule[key]) new RegExp(rule[key], 'u');
    }
    if (rule.include) assert.ok(g.repository[rule.include.slice(1)], rule.include);
    rule.patterns?.forEach(check);
}
check(g);
Object.values(g.repository).forEach(check);
function first(patterns, text) {
    for (const p of patterns) {
        if (p.include) {
            const scope = first(g.repository[p.include.slice(1)].patterns, text);
            if (scope) return scope;
        } else if (new RegExp('^(?:' + (p.match ?? p.begin) + ')').test(text)) {
            return p.name ?? p.beginCaptures[1].name;
        }
    }
}
function scope(text, expected, patterns = g.patterns) {
    assert.match(first(patterns, text) ?? '', expected, text);
}
for (const word of 'module import proved profile type record union nominal linear repr function extern law lemma example requires ensures effects const var return if else while for in match break continue spawn select otherwise consume inout try borrow replaced_by fn'.split(' ')) {
    scope(word, /^keyword/);
}
scope('wait(task)', /^support/);
for (const type of 'I64 I32 U64 U32 U8 F64 Bool Text Bytes Unit List Map Option Result Array Task Channel Json Listener Conn UdpSocket'.split(' ')) {
    scope(type, /^storage.type/);
}
for (const effect of 'io net fs clock random env process ffi'.split(' ')) {
    scope(effect, /effect/, g.patterns.find(p => p.beginCaptures).patterns);
}
scope('/// Doc', /documentation/);
scope('// Note', /double-slash/);
scope('b"//"', /bytes/);
scope("b'x'", /single.byte/);
scope('"x"', /quoted.double/);
scope('12_345.67', /^constant.numeric/);
scope('0xff', /^invalid/);
scope('\\xFF', /^constant.character.escape/, g.repository.byteEscapes.patterns);
scope('\\xFF', /^invalid/, g.repository.textEscapes.patterns);
for (const op of '-> => == != <= >= << >> && || + - * / % = < > ! & | ^ ~ ?'.split(' ')) {
    scope(op, /^keyword.operator/);
}
"##,
    ]);
}

#[test]
fn handles_split_and_joined_frames() {
    node(&[
        "-e",
        r#"
const assert = require('node:assert/strict');
const { frameReader } = require('./lspClient');
const seen = [];
const read = frameReader(msg => seen.push(msg));
const body = JSON.stringify({ value: '🪐' });
const frame = Buffer.from('Content-Type: application/json\r\ncOnTeNt-LeNgTh: ' + Buffer.byteLength(body) + '\r\n\r\n' + body);
for (const byte of frame) read(Buffer.from([byte]));
read(Buffer.concat([frame, frame]));
assert.deepEqual(seen, Array(3).fill(JSON.parse(body)));
for (const header of ['Other: 2', 'Content-Length: 2x', 'Content-Length: 2\r\nContent-Length: 3']) {
    assert.throws(() => frameReader(() => {})(Buffer.from(header + '\r\n\r\n{}')), /Content-Length/);
}
"#,
    ]);
}

#[test]
fn real_editor_session() {
    let dir = common::TestDir::with_files(
        "editor client",
        &[(
            "lib file.rift",
            "module lib\nfunction same(x: Text) -> Text { return x }\n",
        )],
    );
    node(&[
        "-e",
        r#"
const assert = require('node:assert/strict');
const path = require('node:path');
const { pathToFileURL } = require('node:url');
const { LspClient } = require('./lspClient');
const [binary, root] = process.argv.slice(1);
const uri = pathToFileURL(path.join(root, 'app.rift')).href;
const events = [];
const client = new LspClient(binary, root, (method, params) => {
    if (method === 'textDocument/publishDiagnostics' && params.uri === uri) events.push(params);
});
const timer = setTimeout(() => {
    client.child.kill();
    throw new Error('Rift editor session timed out');
}, 30000);

async function test() {
    const { capabilities } = await client.initialize();
    assert.equal(capabilities.positionEncoding, 'utf-16');
    assert.equal(capabilities.textDocumentSync.change, 1);
    const textDocument = { uri };
    const request = (method, params) => client.request('textDocument/' + method, { textDocument, ...params });
    const notify = (method, params) => client.notify('textDocument/' + method, { textDocument, ...params });
    const source = 'module app\nimport lib\nfunction read(name:Text)->Text {\n  return "🪐" + lib.same(name)\n}\n';
    const call = source.split('\n')[3];
    const position = { line: 3, character: call.indexOf('same') };
    notify('didOpen', { textDocument: { uri, languageId: 'rift', version: 1, text: source } });
    const [hover, definition, symbols, formatting] = await Promise.all([
        request('hover', { position }), request('definition', { position }),
        request('documentSymbol'), request('formatting', { options: { tabSize: 2, insertSpaces: true } })
    ]);
    assert.deepEqual(events.pop(), { uri, version: 1, diagnostics: [] });
    assert.match(hover.contents.value, /function same\(x: Text\)/);
    assert.equal(definition.uri, pathToFileURL(path.join(root, 'lib file.rift')).href);
    assert.deepEqual(definition.range.start, { line: 1, character: 9 });
    assert.deepEqual(symbols.map(s => [s.name, s.kind]), [['read', 12]]);
    assert.match(formatting[0].newText, /read\(name: Text\) -> Text/);

    const broken = source.replace('same(name)', 'same(nane)');
    notify('didChange', { textDocument: { uri, version: 2 }, contentChanges: [{ text: broken }] });
    const start = { line: 3, character: call.indexOf('name') };
    const range = { start, end: { line: 3, character: start.character + 4 } };
    const actions = await request('codeAction', { range, context: { diagnostics: [] } });
    const published = events.pop();
    assert.equal(published.version, 2);
    const diagnostic = published.diagnostics.find(d => d.severity === 1);
    assert.deepEqual(diagnostic.range, range);
    assert.ok(diagnostic.code && diagnostic.message);
    const [fix] = actions.find(a => a.kind === 'quickfix').edit.changes[uri];
    assert.deepEqual(fix, { range, newText: 'name' });
    const lines = broken.split('\n');
    lines[3] = lines[3].slice(0, fix.range.start.character) + fix.newText + lines[3].slice(fix.range.end.character);
    notify('didChange', { textDocument: { uri, version: 3 }, contentChanges: [{ text: lines.join('\n') }] });
    notify('didSave', { text: source });
    notify('didClose');
    assert.equal(await client.shutdown(), 0);
    assert.deepEqual(events, [
        { uri, version: 3, diagnostics: [] }, { uri, version: 3, diagnostics: [] }, { uri, diagnostics: [] }
    ]);
}
test().catch(error => { console.error(error); process.exitCode = 1; client.child.kill(); })
    .finally(() => clearTimeout(timer));
"#,
        env!("CARGO_BIN_EXE_rift"),
        dir.to_str().unwrap(),
    ]);
}
