// Checks every byld code block in the documentation with `byard check`, so no
// page shows code the compiler rejects.
//
//   npm run check:snippets
//
// A block that declares a `View` is checked as a file on its own. A block that
// is only a fragment (an attribute list, one element) is skipped: it is not a
// program. So is a block marked `byld nocheck`, for one that needs a project
// around it (declared fonts, a package); check those by hand in a project.
// Blocks whose views call views declared in another block of the same page
// are checked together with the page's other blocks.
//
// The `byard` binary comes from `BYARD`, or else `byard` on the PATH.

import { readFileSync, readdirSync, statSync, mkdtempSync, writeFileSync, rmSync } from 'node:fs';
import { join, relative } from 'node:path';
import { tmpdir } from 'node:os';
import { spawnSync } from 'node:child_process';

const docs = new URL('../src/content/docs/', import.meta.url).pathname;
const byard = process.env.BYARD || 'byard';

function pages(dir) {
	return readdirSync(dir).flatMap((name) => {
		const path = join(dir, name);
		if (statSync(path).isDirectory()) return pages(path);
		return /\.mdx?$/.test(name) ? [path] : [];
	});
}

/** The byld blocks of a page, with the line each starts on. */
function blocks(text) {
	const out = [];
	const lines = text.split('\n');
	for (let i = 0; i < lines.length; i++) {
		const open = lines[i].match(/^(\s*)```byld\b(.*)$/);
		if (!open || /\bnocheck\b/.test(open[2])) continue;
		const indent = open[1].length;
		const body = [];
		let j = i + 1;
		for (; j < lines.length && !/^\s*```\s*$/.test(lines[j]); j++) {
			body.push(lines[j].slice(indent));
		}
		out.push({ line: i + 1, code: body.join('\n') });
		i = j;
	}
	return out;
}

/** Runs `byard check` on one file; returns the diagnostics, or '' when clean. */
function check(code) {
	const dir = mkdtempSync(join(tmpdir(), 'byld-snippet-'));
	try {
		writeFileSync(join(dir, 'main.byd'), code);
		const run = spawnSync(byard, ['check', '--short', join(dir, 'main.byd')], { encoding: 'utf8' });
		if (run.error) throw run.error;
		return run.status === 0 ? '' : `${run.stdout}${run.stderr}`.trim();
	} finally {
		rmSync(dir, { recursive: true, force: true });
	}
}

let checked = 0;
let failed = 0;
for (const page of pages(docs)) {
	const programs = blocks(readFileSync(page, 'utf8')).filter((b) => /\bView\s+[A-Z]/.test(b.code));
	for (const block of programs) {
		// A view that uses another block's views is checked with the whole page.
		const alone = check(block.code);
		const errors = alone && /UnknownView|unknown view/i.test(alone)
			? check(programs.map((b) => b.code).join('\n\n'))
			: alone;
		checked++;
		if (errors) {
			failed++;
			console.log(`\n${relative(docs, page)}:${block.line}\n${errors}`);
		}
	}
}
console.log(`\n${checked} snippets checked, ${failed} with errors`);
process.exit(failed ? 1 : 0);
