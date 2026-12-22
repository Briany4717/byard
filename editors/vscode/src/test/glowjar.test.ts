// Unit tests of what the extension does for Glowjar without VS Code:
// `npm run test:unit`.

import { strict as assert } from 'assert';
import * as path from 'path';
import { test } from 'node:test';

import {
    CURSOR_INTERVAL_MS,
    Throttle,
    cursorParams,
    findGlowjar,
    initializationOptions,
    installCommand,
} from '../glowjar';

test('a configured path is taken only when it is a file', () => {
    const files = new Set(['/opt/glowjar']);
    const isFile = (p: string) => files.has(p);
    assert.equal(findGlowjar('/opt/glowjar', {}, '/home/ana', 'linux', isFile), '/opt/glowjar');
    assert.equal(findGlowjar(' /opt/glowjar ', {}, '/home/ana', 'linux', isFile), '/opt/glowjar');
    // A setting is never second-guessed by a search.
    files.add('/usr/bin/glowjar');
    assert.equal(
        findGlowjar('/nowhere/glowjar', { PATH: '/usr/bin' }, '/home/ana', 'linux', isFile),
        undefined,
    );
});

test('without a setting, PATH is searched and then cargo\'s bin folder', () => {
    const files = new Set([path.join('/home/ana', '.cargo', 'bin', 'glowjar')]);
    const isFile = (p: string) => files.has(p);
    assert.equal(
        findGlowjar(null, { PATH: '/usr/bin:/bin' }, '/home/ana', 'linux', isFile),
        path.join('/home/ana', '.cargo', 'bin', 'glowjar'),
    );
    files.add(path.join('/bin', 'glowjar'));
    assert.equal(
        findGlowjar('', { PATH: '/usr/bin:/bin' }, '/home/ana', 'linux', isFile),
        path.join('/bin', 'glowjar'),
    );
    assert.equal(
        findGlowjar(undefined, { CARGO_HOME: '/c' }, '/home/ana', 'win32', (p) => p === path.join('/c', 'bin', 'glowjar.exe')),
        path.join('/c', 'bin', 'glowjar.exe'),
    );
    assert.equal(findGlowjar(null, {}, '/home/ana', 'linux', () => false), undefined);
});

test('the install command names the server\'s version', () => {
    assert.equal(installCommand('0.2.0-beta.1'), 'cargo install glowjar --version 0.2.0-beta.1');
    assert.equal(installCommand(undefined), 'cargo install glowjar');
});

test('the server is told the plugin sends the cursor and takes reveals', () => {
    assert.deepEqual(initializationOptions('/opt/glowjar'), {
        glowjar: { path: '/opt/glowjar', cursor: true, reveal: true },
    });
    assert.deepEqual(initializationOptions(undefined), {
        glowjar: { path: '', cursor: true, reveal: true },
    });
    assert.deepEqual(cursorParams('file:///p/a.byd', 3, 9), {
        textDocument: { uri: 'file:///p/a.byd' },
        position: { line: 3, character: 9 },
    });
});

test('the cursor is sent at once, then at most every interval, the last one last', () => {
    let clock = 0;
    const sent: number[] = [];
    const timers: { at: number; run: () => void }[] = [];
    const throttle = new Throttle<number>(
        CURSOR_INTERVAL_MS,
        (v) => sent.push(v),
        () => clock,
        (run, ms) => {
            const timer = { at: clock + ms, run };
            timers.push(timer);
            return timer;
        },
        (timer) => timers.splice(timers.indexOf(timer as { at: number; run: () => void }), 1),
    );
    const advance = (ms: number) => {
        clock += ms;
        for (const timer of timers.filter((t) => t.at <= clock)) {
            timers.splice(timers.indexOf(timer), 1);
            timer.run();
        }
    };
    throttle.push(1);
    assert.deepEqual(sent, [1]);
    advance(10);
    throttle.push(2);
    advance(10);
    throttle.push(3);
    assert.deepEqual(sent, [1]);
    advance(30);
    assert.deepEqual(sent, [1, 3]);
    advance(100);
    throttle.push(4);
    assert.deepEqual(sent, [1, 3, 4]);
    throttle.push(5);
    throttle.dispose();
    advance(100);
    assert.deepEqual(sent, [1, 3, 4]);
});
