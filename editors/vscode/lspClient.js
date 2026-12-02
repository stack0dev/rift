'use strict';

const { spawn } = require('node:child_process');
const { pathToFileURL } = require('node:url');

// A read can contain part of a header, part of a UTF-8 character, or several frames.
function frameReader(receive) {
    let header = Buffer.alloc(0);
    let remaining = 0;
    let parts = [];
    return (chunk) => {
        while (chunk.length) {
            if (!remaining) {
                const bytes = header.length ? Buffer.concat([header, chunk]) : chunk;
                const end = bytes.indexOf('\r\n\r\n');
                if (end < 0) {
                    if (bytes.length > 8192) throw new Error('LSP header is too long');
                    header = bytes;
                    return;
                }
                const lengths = bytes.toString('ascii', 0, end).split('\r\n')
                    .filter(line => /^Content-Length:/i.test(line));
                const match = lengths.length === 1 && /^Content-Length:\s*(\d+)\s*$/i.exec(lengths[0]);
                remaining = match && Number(match[1]);
                if (!Number.isSafeInteger(remaining) || remaining <= 0) {
                    throw new Error('Invalid LSP Content-Length');
                }
                header = Buffer.alloc(0);
                chunk = bytes.subarray(end + 4);
            }
            const count = Math.min(remaining, chunk.length);
            parts.push(chunk.subarray(0, count));
            remaining -= count;
            chunk = chunk.subarray(count);
            if (!remaining) {
                const message = JSON.parse(Buffer.concat(parts).toString('utf8'));
                parts = [];
                receive(message);
            }
        }
    };
}

class LspClient {
    constructor(executable, root, onNotification, onError = () => {}, onLog = () => {}) {
        this.pending = new Map();
        this.sequence = 0;
        this.root = root;
        const child = spawn(executable, ['lsp', root], { cwd: root, stdio: 'pipe' });
        this.child = child;

        const fail = error => {
            if (this.failure) return;
            this.failure = error;
            for (const { reject } of this.pending.values()) reject(error);
            this.pending.clear();
            if (!this.stopping) onError(error);
        };
        const read = frameReader(message => {
            if (message.jsonrpc !== '2.0') throw new Error('Invalid LSP message');
            if (message.method) {
                onNotification(message.method, message.params);
            } else {
                const request = this.pending.get(message.id);
                if (!request) return;
                this.pending.delete(message.id);
                if (message.error) request.reject(Object.assign(new Error(message.error.message), message.error));
                else request.resolve(message.result);
            }
        });
        child.stdout.on('data', chunk => {
            try {
                read(chunk);
            } catch (error) {
                fail(error);
                child.kill();
            }
        });
        child.stderr.setEncoding('utf8').on('data', onLog);
        child.on('error', fail);
        child.stdin.on('error', fail);
        this.closed = new Promise(resolve => child.once('close', (code, signal) => {
            fail(new Error('Rift language server closed (' + (signal || code) + ')'));
            resolve(code);
        }));
    }

    send(message) {
        if (this.failure) throw this.failure;
        const body = JSON.stringify({ jsonrpc: '2.0', ...message });
        this.child.stdin.write('Content-Length: ' + Buffer.byteLength(body) + '\r\n\r\n' + body);
    }

    request(method, params) {
        return new Promise((resolve, reject) => {
            const id = ++this.sequence;
            this.send({ id, method, params });
            this.pending.set(id, { resolve, reject });
        });
    }

    notify(method, params) {
        this.send({ method, params });
    }

    async initialize() {
        const result = await this.request('initialize', {
            processId: process.pid,
            rootUri: pathToFileURL(this.root).href,
            capabilities: { textDocument: { documentSymbol: { hierarchicalDocumentSymbolSupport: true } } }
        });
        this.notify('initialized', {});
        return result;
    }

    async shutdown() {
        this.stopping = true;
        const timer = setTimeout(() => this.child.kill(), 3000);
        try {
            await this.request('shutdown', null);
            this.notify('exit', null);
            this.child.stdin.end();
            return await this.closed;
        } finally {
            clearTimeout(timer);
            if (!this.child.stdin.writableEnded) this.child.kill();
        }
    }
}

module.exports = { frameReader, LspClient };
