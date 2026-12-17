import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import vm from 'node:vm';
import { fileURLToPath } from 'node:url';
import { stripTypeScriptTypes } from 'node:module';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const siteRoot = path.resolve(__dirname, '..');

function readComponent(relPath) {
	return fs.readFileSync(path.join(siteRoot, relPath), 'utf8');
}

function extractScript(astroSource) {
	const m = astroSource.match(/<script>([\s\S]*?)<\/script>/);
	assert.ok(m, 'Expected <script> block in Astro component');
	return stripTypeScriptTypes(m[1]);
}

function extractTemplate(astroSource) {
	const m = astroSource.match(/^---[\s\S]*?---\s*([\s\S]*?)\s*(?:<script>|<style>)/);
	assert.ok(m, 'Expected template body in Astro component');
	return m[1].replace(/\{'\{'\}/g, '{').replace(/\{'\}'\}/g, '}');
}

// Lightweight DOM implementation for exercising real component scripts under `node --test`.
function createDom(html = '') {
	const VOID_TAGS = new Set(['input', 'br', 'hr', 'img', 'meta', 'link']);

	class MiniClassList {
		constructor(el) {
			this.el = el;
		}
		_list() {
			return (this.el._attrs.get('class') || '').trim().split(/\s+/).filter(Boolean);
		}
		_set(arr) {
			const val = arr.join(' ');
			if (val) this.el._attrs.set('class', val);
			else this.el._attrs.delete('class');
		}
		contains(cls) {
			return this._list().includes(cls);
		}
		add(...tokens) {
			const set = new Set(this._list());
			for (const t of tokens) if (t) set.add(t);
			this._set([...set]);
		}
		remove(...tokens) {
			const rm = new Set(tokens);
			this._set(this._list().filter((c) => !rm.has(c)));
		}
		toggle(cls, force) {
			const has = this.contains(cls);
			const next = force === undefined ? !has : Boolean(force);
			if (next && !has) this.add(cls);
			else if (!next && has) this.remove(cls);
			return next;
		}
	}

	class MiniElement {
		constructor(tagName, ownerDocument) {
			this.tagName = tagName.toUpperCase();
			this.ownerDocument = ownerDocument;
			this.parentNode = null;
			this.children = [];
			this._attrs = new Map();
			this._text = '';
			this._value = undefined;
			this.checked = false;
			this.disabled = false;
			this.style = {};
			this.scrollTop = 0;
			this.scrollHeight = 400;
			this.clientHeight = 200;
			this.offsetWidth = 80;
			this.offsetLeft = 2;
			this.offsetTop = 0;
			this.offsetHeight = 60;
			this._listeners = new Map();
			this.classList = new MiniClassList(this);
			this.scrollCalls = [];
			this.dataset = new Proxy(
				{},
				{
					get: (_, prop) => {
						const attr = 'data-' + String(prop).replace(/[A-Z]/g, (m) => '-' + m.toLowerCase());
						return this._attrs.get(attr);
					},
					set: (_, prop, val) => {
						const attr = 'data-' + String(prop).replace(/[A-Z]/g, (m) => '-' + m.toLowerCase());
						this._attrs.set(attr, String(val));
						return true;
					},
				},
			);
		}
		get className() {
			return this._attrs.get('class') || '';
		}
		set className(v) {
			if (v) this._attrs.set('class', String(v));
			else this._attrs.delete('class');
		}
		get value() {
			if (this._value !== undefined) return this._value;
			if (this.tagName === 'TEXTAREA') return this.textContent;
			return this._attrs.get('value') ?? '';
		}
		set value(v) {
			this._value = String(v);
		}
		get childElementCount() {
			return this.children.length;
		}
		get textContent() {
			if (this.children.length === 0) return this._text;
			return this._text + this.children.map((c) => c.textContent).join('');
		}
		set textContent(v) {
			this.children = [];
			this._text = String(v ?? '');
		}
		get innerHTML() {
			return this._serializeChildren();
		}
		set innerHTML(v) {
			this.children = [];
			this._text = '';
			const parsed = parseFragment(String(v ?? ''), this.ownerDocument);
			for (const c of parsed.children) {
				c.parentNode = this;
				this.children.push(c);
			}
			this._text = parsed._text;
		}
		_serializeChildren() {
			return this._text + this.children.map((c) => c._serialize()).join('');
		}
		_serialize() {
			const tag = this.tagName.toLowerCase();
			const attrs = [...this._attrs.entries()].map(([k, v]) => ` ${k}="${v}"`).join('');
			if (VOID_TAGS.has(tag)) return `<${tag}${attrs} />`;
			return `<${tag}${attrs}>${this._serializeChildren()}</${tag}>`;
		}
		setAttribute(name, val) {
			this._attrs.set(name, String(val));
		}
		getAttribute(name) {
			return this._attrs.has(name) ? this._attrs.get(name) : null;
		}
		hasAttribute(name) {
			return this._attrs.has(name);
		}
		appendChild(child) {
			child.parentNode = this;
			this.children.push(child);
			return child;
		}
		focus() {
			this.ownerDocument.activeElement = this;
		}
		blur() {
			if (this.ownerDocument.activeElement === this) {
				this.ownerDocument.activeElement = this.ownerDocument.body;
			}
		}
		scrollTo(opts) {
			this.scrollCalls.push(opts);
			if (opts && typeof opts.top === 'number') this.scrollTop = opts.top;
		}
		addEventListener(type, fn) {
			if (!this._listeners.has(type)) this._listeners.set(type, []);
			this._listeners.get(type).push(fn);
		}
		dispatchEvent(ev) {
			ev.target = ev.target ?? this;
			ev.defaultPrevented = false;
			ev.preventDefault = () => {
				ev.defaultPrevented = true;
			};
			let stopped = false;
			ev.stopPropagation = () => {
				stopped = true;
			};
			let cur = this;
			while (cur) {
				const list = cur._listeners.get(ev.type);
				if (list) {
					for (const fn of [...list]) fn.call(cur, ev);
				}
				if (stopped) break;
				cur = cur.parentNode;
			}
			return !ev.defaultPrevented;
		}
		querySelector(sel) {
			return this.querySelectorAll(sel)[0] ?? null;
		}
		querySelectorAll(sel) {
			const parts = sel.split(',').map((s) => s.trim()).filter(Boolean);
			const results = [];
			const seen = new Set();
			const walk = (node) => {
				for (const child of node.children) {
					for (const part of parts) {
						if (matchesCompound(child, part) && !seen.has(child)) {
							seen.add(child);
							results.push(child);
							break;
						}
					}
					walk(child);
				}
			};
			walk(this);
			return results;
		}
	}

	function matchesSimple(el, simple) {
		// Supports tag, .class, [attr], [attr="val"]
		let rest = simple;
		const tagMatch = rest.match(/^[a-zA-Z0-9_-]+/);
		if (tagMatch) {
			if (el.tagName.toLowerCase() !== tagMatch[0].toLowerCase()) return false;
			rest = rest.slice(tagMatch[0].length);
		}
		while (rest.length > 0) {
			if (rest[0] === '.') {
				const m = rest.match(/^\.([a-zA-Z0-9_-]+)/);
				if (!m || !el.classList.contains(m[1])) return false;
				rest = rest.slice(m[0].length);
			} else if (rest[0] === '[') {
				const m = rest.match(/^\[([a-zA-Z0-9_-]+)(?:=(?:"([^"]*)"|'([^']*)'|([^\]]*)))?\]/);
				if (!m) return false;
				const attrName = m[1];
				const expected = m[2] ?? m[3] ?? m[4];
				const actual = el.getAttribute(attrName);
				if (actual === null) return false;
				if (expected !== undefined && actual !== expected) return false;
				rest = rest.slice(m[0].length);
			} else {
				return false;
			}
		}
		return true;
	}

	function matchesCompound(el, selector) {
		const tokens = selector.trim().split(/\s+/);
		if (!matchesSimple(el, tokens[tokens.length - 1])) return false;
		let cur = el.parentNode;
		for (let i = tokens.length - 2; i >= 0; i--) {
			while (cur && !matchesSimple(cur, tokens[i])) cur = cur.parentNode;
			if (!cur) return false;
			cur = cur.parentNode;
		}
		return true;
	}

	function decodeEntities(str) {
		return str
			.replace(/&quot;/g, '"')
			.replace(/&#39;/g, "'")
			.replace(/&lt;/g, '<')
			.replace(/&gt;/g, '>')
			.replace(/&amp;/g, '&');
	}

	function parseAttributes(attrStr) {
		const attrs = new Map();
		const re = /([a-zA-Z0-9_:-]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+)))?/g;
		let m;
		while ((m = re.exec(attrStr)) !== null) {
			const name = m[1];
			const val = m[2] ?? m[3] ?? m[4] ?? '';
			attrs.set(name, decodeEntities(val));
		}
		return attrs;
	}

	function parseFragment(source, ownerDocument) {
		const root = new MiniElement('div', ownerDocument);
		const stack = [root];
		const cleaned = source.replace(/<!--[\s\S]*?-->/g, '');
		const tagRe = /<\/?([a-zA-Z0-9_-]+)([^>]*)>/g;
		let lastIdx = 0;
		let m;
		while ((m = tagRe.exec(cleaned)) !== null) {
			if (m.index > lastIdx) {
				const text = cleaned.slice(lastIdx, m.index);
				if (text) stack[stack.length - 1]._text += decodeEntities(text);
			}
			const full = m[0];
			const tag = m[1].toLowerCase();
			const rawAttrs = m[2] || '';
			if (full.startsWith('</')) {
				for (let i = stack.length - 1; i > 0; i--) {
					if (stack[i].tagName.toLowerCase() === tag) {
						stack.length = i;
						break;
					}
				}
			} else {
				const selfClosing = rawAttrs.trimEnd().endsWith('/') || VOID_TAGS.has(tag);
				const el = new MiniElement(tag, ownerDocument);
				el._attrs = parseAttributes(selfClosing ? rawAttrs.replace(/\/\s*$/, '') : rawAttrs);
				stack[stack.length - 1].appendChild(el);
				if (!selfClosing) stack.push(el);
			}
			lastIdx = tagRe.lastIndex;
		}
		if (lastIdx < cleaned.length) {
			stack[stack.length - 1]._text += decodeEntities(cleaned.slice(lastIdx));
		}
		return root;
	}

	const doc = {
		documentElement: null,
		body: null,
		activeElement: null,
		querySelector(sel) {
			return this.body.querySelector(sel);
		},
		querySelectorAll(sel) {
			return this.body.querySelectorAll(sel);
		},
	};
	doc.documentElement = new MiniElement('html', doc);
	doc.body = parseFragment(html, doc);
	doc.documentElement.appendChild(doc.body);
	doc.activeElement = doc.body;
	return doc;
}

function runWorkbenchScript() {
	const src = readComponent('src/components/Workbench.astro');
	const html = extractTemplate(src);
	const js = extractScript(src);
	const document = createDom(html);
	const storage = new Map();
	const context = {
		document,
		window: { addEventListener() {} },
		requestAnimationFrame() {},
		localStorage: {
			getItem: (k) => storage.get(k) ?? null,
			setItem: (k, v) => storage.set(k, String(v)),
		},
		HTMLElement: Object,
		HTMLButtonElement: Object,
		HTMLInputElement: Object,
		HTMLTextAreaElement: Object,
		Number,
		String,
		Boolean,
		Object,
		Array,
		Math,
		JSON,
	};
	vm.runInNewContext(js, context);
	return { document, root: document.querySelector('[data-workbench]') };
}

function spyInnerHtml(el) {
	let count = 0;
	const proto = Object.getPrototypeOf(el);
	const desc = Object.getOwnPropertyDescriptor(proto, 'innerHTML');
	Object.defineProperty(el, 'innerHTML', {
		configurable: true,
		get() {
			return desc.get.call(this);
		},
		set(v) {
			count++;
			return desc.set.call(this, v);
		},
	});
	return () => count;
}

test('Finding 1: escapeHtml escapes quotes and prevents attribute breakout in renderRulesList()', () => {
	const { root } = runWorkbenchScript();
	root.querySelector('[data-wb-toggle-feedback]').dispatchEvent({ type: 'click' });
	root.querySelector('[data-wb-add-rule]').dispatchEvent({ type: 'click' });

	const firstInp = root.querySelector('[data-rule-idx="0"]');
	const payload = 'bad" autofocus onfocus="alert(1)\' single';
	firstInp.value = payload;
	firstInp.dispatchEvent({ type: 'input' });

	// Adding a second rule triggers a full renderRulesList() HTML rebuild from `rules`
	root.querySelector('[data-wb-add-rule]').dispatchEvent({ type: 'click' });

	const rebuiltInp = root.querySelector('[data-rule-idx="0"]');
	assert.equal(rebuiltInp.value, payload);
	assert.equal(rebuiltInp.getAttribute('autofocus'), null);
	assert.equal(rebuiltInp.getAttribute('onfocus'), null);
});

test('Finding 2: clicking textarea or strip on unselected hunk stops propagation and preserves focus', () => {
	const { document, root } = runWorkbenchScript();
	// Reject hunk 2 so its noteBox renders, then select hunk 1 (default is 1, toggleDecision(2) changed it to 2)
	root.querySelector('[data-wb-act="reject"][data-hunk="2"]').dispatchEvent({ type: 'click' });
	root.querySelector('[data-wb-hunk="1"]').dispatchEvent({ type: 'click' });
	assert.ok(root.querySelector('[data-wb-hunk="1"]').classList.contains('is-selected'));

	const ta2 = root.querySelector('[data-edit-note="2"]');
	assert.ok(ta2, 'Expected hunk 2 note textarea to be rendered');
	ta2.focus();
	ta2.dispatchEvent({ type: 'click' });

	assert.equal(document.activeElement, ta2, 'Textarea must retain focus after click');
	assert.equal(root.querySelector('[data-edit-note="2"]'), ta2, 'Textarea DOM node must not be replaced');
	assert.ok(root.querySelector('[data-wb-hunk="1"]').classList.contains('is-selected'), 'Hunk 1 must remain selected');
	assert.ok(!root.querySelector('[data-wb-hunk="2"]').classList.contains('is-selected'), 'Click must not bubble to hunk 2');

	// Clicking agent-note context strip on unselected hunk 2 must not select hunk 2
	const strip2 = root.querySelector('[data-wb-strip="2"]');
	strip2.dispatchEvent({ type: 'click' });
	assert.equal(strip2.getAttribute('aria-expanded'), 'true');
	assert.ok(root.querySelector('[data-wb-hunk="1"]').classList.contains('is-selected'));
});

test('Finding 3: file-level Reject replaces default Ask note and file-level Comment preserves custom notes', () => {
	const { root } = runWorkbenchScript();

	// Hunk 2 starts pending with defaultNotes.ask pre-populated; Reject file must replace it with defaultNotes.reject
	root.querySelector('[data-wb-reject-file="limiter"]').dispatchEvent({ type: 'click' });
	const ta2 = root.querySelector('[data-edit-note="2"]');
	assert.ok(ta2);
	assert.match(ta2.value, /Guard against u128 -> u32 truncation/);

	// Edit hunk 1's note to a custom note, then Comment file: custom note must be preserved, default note updated
	const ta1 = root.querySelector('[data-edit-note="1"]');
	ta1.value = 'Custom reviewer note on hunk 1';
	ta1.dispatchEvent({ type: 'input' });

	root.querySelector('[data-wb-comment-file="limiter"]').dispatchEvent({ type: 'click' });
	assert.equal(root.querySelector('[data-edit-note="1"]').value, 'Custom reviewer note on hunk 1');
	assert.match(root.querySelector('[data-edit-note="2"]').value, /Advance self\.last/);
});

test('Finding 4: LoopGuide .v-body overrides .wb-rail-list 2-column @container grid', () => {
	const loopSrc = readComponent('src/components/LoopGuide.astro');
	const siteCss = fs.readFileSync(path.join(siteRoot, 'src/styles/site.css'), 'utf8');

	assert.match(siteCss, /@container\s*\(max-width:\s*620px\)[\s\S]*?\.wb-rail-list\s*\{[\s\S]*?display:\s*grid;/);
	assert.match(
		loopSrc,
		/\.v-body\s+\.wb-rail-list\s*\{[\s\S]*?display:\s*flex;\s*flex-direction:\s*column;/,
	);
});

test('Finding 5: TUI mode ignores m/? for hidden footDrawer, Escape closes Turn modal, and j/k scroll tuiStreamEl', () => {
	const { root } = runWorkbenchScript();
	const frame = root.querySelector('.wb-frame');

	// Open footDrawer in GUI, then switch to TUI
	frame.dispatchEvent({ type: 'keydown', key: 'm' });
	assert.ok(!root.querySelector('[data-wb-foot-feedback]').classList.contains('is-hidden'));

	root.querySelector('[data-wb-mode="tui"]').dispatchEvent({ type: 'click' });
	const footFb = root.querySelector('[data-wb-foot-feedback]');
	const footKeys = root.querySelector('[data-wb-foot-keys]');

	// m and ? in TUI must not toggle GUI drawers
	frame.dispatchEvent({ type: 'keydown', key: 'm' });
	assert.ok(!footFb.classList.contains('is-hidden'), 'm in TUI must not toggle hidden GUI feedback drawer');
	frame.dispatchEvent({ type: 'keydown', key: '?' });
	assert.ok(footKeys.classList.contains('is-hidden'), '? in TUI must not open hidden GUI keys drawer');

	// Open Turn modal in TUI, Escape must close Turn modal instead of clearing hidden footDrawer
	frame.dispatchEvent({ type: 'keydown', key: 't' });
	const tuiTurn = root.querySelector('[data-wb-tui-turn]');
	assert.ok(!tuiTurn.classList.contains('is-hidden'));
	frame.dispatchEvent({ type: 'keydown', key: 'Escape' });
	assert.ok(tuiTurn.classList.contains('is-hidden'), 'Escape in TUI must close the Turn modal');
	assert.ok(!footFb.classList.contains('is-hidden'), 'Escape in TUI must not touch hidden GUI footDrawer');

	// j and k in TUI must scroll tuiStreamEl when target hunk is outside viewport
	const tuiStream = root.querySelector('[data-wb-tui-stream]');
	tuiStream.scrollCalls.length = 0;
	tuiStream.scrollTop = 250;
	frame.dispatchEvent({ type: 'keydown', key: 'j' });
	assert.ok(tuiStream.scrollCalls.length >= 1, 'j in TUI must scroll tuiStreamEl');
	tuiStream.scrollTop = 250;
	frame.dispatchEvent({ type: 'keydown', key: 'k' });
	assert.ok(tuiStream.scrollCalls.length >= 2, 'k in TUI must scroll tuiStreamEl');
});

test('Finding 6: render() avoids unconditional innerHTML rebuilds for unchanged GUI diff/note/rules and hidden TUI', () => {
	const { root } = runWorkbenchScript();
	const frame = root.querySelector('.wb-frame');

	const codeBox1 = root.querySelector('[data-wb-code-box="1"]');
	const noteBox1 = root.querySelector('[data-wb-note="1"]');
	const rulesList = root.querySelector('[data-wb-rules-list]');
	const tuiStream = root.querySelector('[data-wb-tui-stream]');

	const getCodeWrites = spyInnerHtml(codeBox1);
	const getNoteWrites = spyInnerHtml(noteBox1);
	const getRulesWrites = spyInnerHtml(rulesList);
	const getTuiWrites = spyInnerHtml(tuiStream);

	// Perform GUI operations that do not change splitView, hunk 1 note, rules, or switch to TUI
	frame.dispatchEvent({ type: 'keydown', key: 'o' });
	frame.dispatchEvent({ type: 'keydown', key: 't' });
	frame.dispatchEvent({ type: 'keydown', key: 't' });
	root.querySelector('[data-wb-hunk="0"]').dispatchEvent({ type: 'click' });
	const gen = root.querySelector('[data-wb-general-input]');
	gen.value = 'Keep it concise';
	gen.dispatchEvent({ type: 'input' });

	assert.equal(getCodeWrites(), 0, 'GUI code box innerHTML must not rebuild when splitView is unchanged');
	assert.equal(getNoteWrites(), 0, 'GUI noteBox innerHTML must not rebuild when decision/visibility is unchanged');
	assert.equal(getRulesWrites(), 0, 'Rules list innerHTML must not rebuild while drawer is closed / unchanged');
	assert.equal(getTuiWrites(), 0, 'Hidden TUI stream innerHTML must not rebuild while in GUI mode');

	// Switching to TUI mode renders TUI stream once
	root.querySelector('[data-wb-mode="tui"]').dispatchEvent({ type: 'click' });
	assert.equal(getTuiWrites(), 1, 'TUI stream must render when switching to TUI mode');

	// Toggling commit in TUI mode should not rebuild tuiStreamEl.innerHTML because stream content is unchanged
	frame.dispatchEvent({ type: 'keydown', key: 'o' });
	assert.equal(getTuiWrites(), 1, 'TUI stream innerHTML must not rebuild when stream markup is unchanged');
});

test('Finding 7: LoopGuide mobile step progress keeps text accessible to screen readers', () => {
	const loopSrc = readComponent('src/components/LoopGuide.astro');
	assert.doesNotMatch(loopSrc, /<p[^>]*class="loop-now"[^>]*aria-hidden="true"/);

	const mobileBlock = loopSrc.match(/@media\s*\(max-width:\s*560px\)\s*\{([\s\S]*?)\n\t\}/);
	assert.ok(mobileBlock, 'Expected @media (max-width: 560px) block');
	const spanRule = mobileBlock[1].match(/\.loop-progress-step\s*>\s*span\s*\{([\s\S]*?)\}/);
	assert.ok(spanRule, 'Expected .loop-progress-step > span rule in mobile media query');
	assert.doesNotMatch(spanRule[1], /display\s*:\s*none/);
	assert.match(spanRule[1], /position\s*:\s*absolute/);
	assert.match(spanRule[1], /width\s*:\s*1px/);
});

test('Finding 8: DocsHeader only sets aria-current="page" on /docs/ index, not subpages', () => {
	const headerSrc = readComponent('src/components/DocsHeader.astro');
	assert.doesNotMatch(headerSrc, /<a\s+href=\{`\$\{base\}\/docs\/`\}\s+aria-current="page"/);

	const fmMatch = headerSrc.match(/^---\r?\n([\s\S]*?)\r?\n---/);
	assert.ok(fmMatch);
	const fmBody = fmMatch[1]
		.split(/\r?\n/)
		.filter((l) => !l.trim().startsWith('import ') && !l.trim().startsWith('//'))
		.join('\n');

	const evalHeaderState = (baseUrl, pathname) => {
		const sandbox = {
			config: { pagefind: true, components: { Search: '' } },
			importMetaEnv: { BASE_URL: baseUrl },
			Astro: { url: { pathname } },
		};
		const code = fmBody
			.replace(/import\.meta\.env/g, 'importMetaEnv')
			.concat('\nreturn { isDocsIndex, isDocsSection };');
		return new Function(...Object.keys(sandbox), code)(...Object.values(sandbox));
	};

	assert.deepEqual(evalHeaderState('/', '/docs/'), { isDocsIndex: true, isDocsSection: true });
	assert.deepEqual(evalHeaderState('/', '/docs'), { isDocsIndex: true, isDocsSection: true });
	assert.deepEqual(evalHeaderState('/', '/docs/install/'), { isDocsIndex: false, isDocsSection: true });
	assert.deepEqual(evalHeaderState('/sub/', '/sub/docs/cli/'), { isDocsIndex: false, isDocsSection: true });
	assert.deepEqual(evalHeaderState('/', '/'), { isDocsIndex: false, isDocsSection: false });
});

test('Finding 9: CopyCommand cancels previous timeout on rapid double-click', async () => {
	const src = readComponent('src/components/CopyCommand.astro');
	const html = extractTemplate(src);
	const js = extractScript(src);
	const document = createDom(html);

	let now = 0;
	let nextId = 1;
	const timers = new Map();
	const fakeSetTimeout = (fn, ms) => {
		const id = nextId++;
		timers.set(id, { at: now + ms, fn });
		return id;
	};
	const fakeClearTimeout = (id) => {
		timers.delete(id);
	};
	const advanceBy = (ms) => {
		now += ms;
		for (const [id, t] of [...timers.entries()]) {
			if (t.at <= now) {
				timers.delete(id);
				t.fn();
			}
		}
	};

	vm.runInNewContext(js, {
		document,
		navigator: { clipboard: { writeText: async () => {} } },
		setTimeout: fakeSetTimeout,
		clearTimeout: fakeClearTimeout,
		HTMLButtonElement: Object,
	});

	const btn = document.querySelector('.copy-btn');
	btn.dispatchEvent({ type: 'click' });
	await new Promise((r) => setImmediate(r));
	assert.ok(btn.classList.contains('done'));

	advanceBy(800);
	btn.dispatchEvent({ type: 'click' });
	await new Promise((r) => setImmediate(r));
	assert.ok(btn.classList.contains('done'));

	// At t=1600ms (past first 1500ms timeout, 800ms after second click), .done must still be set
	advanceBy(800);
	assert.ok(btn.classList.contains('done'), 'First timeout must be cancelled so .done is not cleared prematurely');

	// At t=2300ms (1500ms after second click), .done must be cleared
	advanceBy(700);
	assert.ok(!btn.classList.contains('done'));
});
