// Glowjar beside VS Code (RFC-0077 §8): where Glowjar is, what the language
// server is told about it, and the cursor sent to it. Nothing here imports
// `vscode`, so the unit tests run under plain Node.

import * as path from 'path';

/** The `byld.glowjar.show` command, served by byld-lsp itself. */
export const SHOW_COMMAND = 'byld.glowjar.show';
/** The notification that carries the cursor to byld-lsp, and on to Glowjar. */
export const CURSOR = 'byld/cursor';
/** The notification byld-lsp sends when the editor lacks `window/showDocument`. */
export const REVEAL = 'byld/reveal';
/** The error code byld-lsp answers `byld.glowjar.show` with when it finds no Glowjar. */
export const GLOWJAR_MISSING = -32102;
/** How often, at most, the cursor is sent: it follows typing and dragging. */
export const CURSOR_INTERVAL_MS = 50;

export interface Place {
    line: number;
    character: number;
}

/** What `byld/cursor` carries. */
export interface CursorParams {
    textDocument: { uri: string };
    position: Place;
}

/** What `byld/reveal` carries. */
export interface RevealParams {
    uri: string;
    range: { start: Place; end: Place };
    takeFocus: boolean;
}

/** What `byld.glowjar.show` takes. */
export interface ShowArgument {
    uri: string;
    view?: string;
    preview?: string;
    line: number;
}

/** The name of Glowjar's executable on `platform`. */
export function executableName(platform: string): string {
    return platform === 'win32' ? 'glowjar.exe' : 'glowjar';
}

/**
 * Where Glowjar is: the configured path when one is set (never second-guessed:
 * a path that is not a file finds nothing), else on `PATH`, else in cargo's
 * `bin` folder, where `cargo install` puts it and where an editor started from
 * a desktop often has no `PATH` to.
 */
export function findGlowjar(
    configured: string | null | undefined,
    env: { [name: string]: string | undefined },
    home: string,
    platform: string,
    isFile: (p: string) => boolean,
): string | undefined {
    if (configured && configured.trim() !== '') {
        const wanted = configured.trim();
        return isFile(wanted) ? wanted : undefined;
    }
    const name = executableName(platform);
    const delimiter = platform === 'win32' ? ';' : ':';
    const candidates: string[] = [];
    for (const dir of (env.PATH || '').split(delimiter)) {
        if (dir) {
            candidates.push(path.join(dir, name));
        }
    }
    const cargoHome = env.CARGO_HOME || path.join(home, '.cargo');
    candidates.push(path.join(cargoHome, 'bin', name));
    return candidates.find(isFile);
}

/** The one command that installs the Glowjar of byld-lsp's `version`. */
export function installCommand(version: string | undefined): string {
    return version ? `cargo install glowjar --version ${version}` : 'cargo install glowjar';
}

/** What the plugin tells the server about Glowjar in `initializationOptions`. */
export function initializationOptions(glowjarPath: string | undefined): object {
    return { glowjar: { path: glowjarPath ?? '', cursor: true, reveal: true } };
}

/** The `byld/cursor` params for a cursor at `line` and `character` of `uri`. */
export function cursorParams(uri: string, line: number, character: number): CursorParams {
    return { textDocument: { uri }, position: { line, character } };
}

/**
 * Sends at most one value every `interval` ms: the first at once, then the
 * last one that came during the wait, when the wait ends. A cursor dragged
 * across a file is sent as it moves, not once for every character.
 */
export class Throttle<T> {
    private last = -Infinity;
    private waiting: T | undefined;
    private timer: unknown;

    constructor(
        private readonly interval: number,
        private readonly send: (value: T) => void,
        private readonly now: () => number,
        private readonly later: (run: () => void, ms: number) => unknown,
        private readonly cancel: (timer: unknown) => void,
    ) {}

    push(value: T): void {
        const since = this.now() - this.last;
        if (since >= this.interval && this.timer === undefined) {
            this.last = this.now();
            this.send(value);
            return;
        }
        this.waiting = value;
        if (this.timer === undefined) {
            this.timer = this.later(() => this.flush(), Math.max(0, this.interval - since));
        }
    }

    private flush(): void {
        this.timer = undefined;
        if (this.waiting !== undefined) {
            const value = this.waiting;
            this.waiting = undefined;
            this.last = this.now();
            this.send(value);
        }
    }

    /** Drops what is waiting. */
    dispose(): void {
        if (this.timer !== undefined) {
            this.cancel(this.timer);
            this.timer = undefined;
        }
        this.waiting = undefined;
    }
}
