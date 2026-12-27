// The pages VI:MP draws its interface with (client/uipages.h): the chat, the player list and the HUD, in a real browser
// without the game: what they show, what they send back, that no name or line becomes HTML, and that nothing moves while
// nothing happens. Needs Chrome or Chromium (CHROME names it).
//
//   node --test tools/test-interface-pages.mjs
import assert from 'node:assert/strict';
import { execFileSync, spawnSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

const chrome = [process.env.CHROME, 'google-chrome', 'chromium', 'chromium-browser', '/opt/pw-browsers/chromium']
    .find(c => c && spawnSync(c, ['--version']).status === 0);
const read = path => readFileSync(new URL('../' + path, import.meta.url), 'utf8');
const resource = name => {
    const at = `server-data/resources/${name}/html/`;
    return read(at + 'index.html').replace('<link rel="stylesheet" href="style.css">', () => `<style>${read(at + 'style.css')}</style>`)
        .replace('<script src="app.js"></script>', () => `<script>${read(at + 'app.js')}</script>`);
};
const pages = { chat: () => resource('chat'), players: () => resource('playerlist'), hud: () => read('client/hud.html') };

// Runs `steps` in the page after it loaded; it gets the calls the page made and gives back what to look at.
function run(page, steps) {
    const dir = mkdtempSync(join(tmpdir(), 'vimp-interface-'));
    const before = `<script>const calls=[];window.GetParentResourceName=()=>'page';
        window.fetch=(url,o)=>{calls.push([url.split('/').pop(),o.body]);return Promise.resolve()};</script>`;
    const after = `<script>(async()=>{
        const wait=ms=>new Promise(r=>setTimeout(r,ms));
        const send=async m=>{window.postMessage(m,'*');await wait(20)};
        const $=s=>document.querySelector(s),all=s=>[...document.querySelectorAll(s)];
        const seen=s=>all(s).filter(e=>e.getClientRects().length).map(e=>e.textContent);
        const key=(key,o={})=>$('#entry').dispatchEvent(new KeyboardEvent('keydown',{key,bubbles:true,cancelable:true,...o}));
        const type=text=>{const e=$('#entry');if(!e.dispatchEvent(new InputEvent('beforeinput',{data:text,inputType:'insertText',bubbles:true,cancelable:true})))return;
            e.setRangeText(text,e.selectionStart,e.selectionEnd,'end');e.dispatchEvent(new InputEvent('input',{bubbles:true}))};
        const line=(text,o={})=>({kind:'player',name:'Ana',text,color:'#27d3c3',age:0,stamp:'21:47',...o});
        let out;try{out={ok:await(${steps})({send,wait,$,all,seen,key,type,line,calls})}}catch(e){out={error:String(e.stack||e)}}
        document.documentElement.replaceChildren();const p=document.createElement('pre');
        p.textContent='RESULT'+btoa(unescape(encodeURIComponent(JSON.stringify(out))))+'END';document.documentElement.append(p)})()</script>`;
    try {
        const file = join(dir, 'page.html');
        writeFileSync(file, pages[page]().replace('<head>', () => '<head>' + before).replace('</body>', () => after + '</body>'));
        const dom = execFileSync(chrome, ['--headless', '--no-sandbox', '--disable-gpu', '--window-size=1920,1080', `--user-data-dir=${join(dir, 'profile')}`,
            '--virtual-time-budget=30000', '--dump-dom', `file://${file}`], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'], timeout: 30_000 });
        const out = JSON.parse(Buffer.from(/<pre>RESULT(.*?)END/s.exec(dom)?.[1] ?? assert.fail('the page did not finish'), 'base64').toString());
        assert.equal(out.error, undefined);
        return out.ok;
    } finally {
        rmSync(dir, { recursive: true, force: true, maxRetries: 5 });
    }
}
const options = { skip: chrome ? false : 'no Chrome or Chromium here (set CHROME)' };

test('the pages embedded in the client are plain ASCII', () => {   // client/CMakeLists.txt, embed_text cuts them by bytes
    for (const page of Object.values(pages)) assert.match(page(), /^[\x00-\x7f]*$/);
});

test('every page says it is ready and shows nothing by itself', options, () => {
    for (const page of Object.keys(pages)) {
        const got = run(page, async ({ wait, calls }) => { await wait(50); return { calls, text: document.body.innerText.trim(), moving: document.getAnimations().length }; });
        assert.deepEqual(got, { calls: [['vimp-ready', '']], text: '', moving: 0 }, page);
    }
});

test('the chat shows its lines as text, for a while', options, () => {
    const got = run('chat', async ({ send, wait, all, seen, line }) => {
        await send({ type: 'vimp:chat', show: true, lines: 2, linesTyping: 12, max: 150 });
        await send({ type: 'vimp:chat:lines', lines: [line('one'), line('<img src=x onerror=calls.push(1)>', { name: '<b>Eve</b>' }), line('waves', { kind: 'me' })] });
        const first = seen('.line'), html = all('.line img, .line b').length;
        await wait(13500);
        const fading = seen('.line.gone').length;
        await wait(1000);
        return { first, html, fading, last: seen('.line'), moving: document.getAnimations().length };
    });
    assert.equal(got.first.length, 2, 'only the newest two');
    assert.match(got.first[0], /<b>Eve<\/b><img src=x/);
    assert.match(got.first[1], /\* Anawaves/);
    assert.deepEqual([got.html, got.fading, got.last, got.moving], [0, 2, [], 0]);
});

test('the chat sends what the player writes, once', options, () => {
    const got = run('chat', async ({ send, seen, key, type, $, calls }) => {
        await send({ type: 'vimp:chat', show: true, lines: 7, linesTyping: 12, max: 10 });
        await send({ type: 'vimp:chat:open', text: '' });
        calls.length = 0;
        const focused = document.activeElement === $('#entry');
        key('t', { repeat: true }); type('t');          // the key that opened it, still held
        const held = $('#entry').value;
        key('h'); type('hol\u00e1 \u00bfqu\u00e9 tal?');
        const cut = $('#entry').value;
        key('Enter'); key('Enter', { repeat: true });
        const closed = seen('#bar').length;
        await send({ type: 'vimp:chat:open', text: 'x' });
        key('ArrowUp');
        const before = $('#entry').value;
        key('ArrowDown');
        const draft = $('#entry').value;
        key('Escape');
        await send({ type: 'vimp:chat:open', text: '' });
        key('Enter');
        return { focused, held, cut, closed, before, draft, calls };
    });
    assert.deepEqual(got, { focused: true, held: '', cut: 'hol\u00e1 \u00bfqu\u00e9 ', closed: 0, before: 'hol\u00e1 \u00bfqu\u00e9 ', draft: 'x',
        calls: [['vimp-chat-send', 'hol\u00e1 \u00bfqu\u00e9 '], ['vimp-chat-close', 'Escape'], ['vimp-chat-close', 'Enter']] });
});

test('the chat offers the commands and completes them', options, () => {
    const got = run('chat', async ({ send, seen, key, type, $ }) => {
        await send({ type: 'vimp:chat', show: true });
        await send({ type: 'vimp:chat:commands', commands: [{ name: 'players', args: '', what: 'who is here', server: false },
            { name: 'passive', args: '', what: '', server: true }, { name: 'help', args: '', what: '', server: false }] });
        await send({ type: 'suggest', commands: [{ name: 'pay', args: '[id]', what: '<i>money</i>' }] });
        await send({ type: 'vimp:chat:open', text: '' });
        key('/'); type('/p');
        const offered = seen('.hint b');
        const text = [];
        for (let i = 0; i < 3; ++i) { key('Tab'); text.push($('#entry').value); }
        $('#entry').value = ''; type('/h'); key('Tab'); text.push($('#entry').value);
        $('#entry').value = ''; type('/pay 3');
        return { offered, text, usage: seen('.hint') };
    });
    assert.deepEqual(got.offered, ['/players', '/passive', '/pay']);
    assert.deepEqual(got.text, ['/players', '/passive', '/pay', '/help ']);
    assert.deepEqual(got.usage, ['/pay[id]<i>money</i>']);
});

test('the player list shows who it is told', options, () => {
    const got = run('players', async ({ send, seen, all, $ }) => {
        const row = o => ({ name: 'Ana', state: '', color: '#3ee0a1', word: '#a99fc2', health: 1, bar: '#3ee0a1', dist: 4, ...o });
        await send({ type: 'vimp:players', show: true, title: 'PLAYERS', summary: '3 online', key: 'F3', more: 2, rows: [row({ me: true, dist: -1 }), row({ name: '<b>Eve</b>', dist: 1240, state: 'driving' })] });
        const rows = seen('.row'), html = all('.row b').length, more = seen('footer');
        await send({ type: 'vimp:players', show: true, rows: [] });
        const empty = getComputedStyle($('#rows'), '::after').content;
        await send({ type: 'vimp:players', show: false });
        return { rows, html, more, empty, hidden: seen('#list').length, moving: document.getAnimations().length };
    });
    assert.deepEqual(got, { rows: ['Ana', '<b>Eve</b>driving1.2 km'], html: 0, more: ['AND 2 MORE'], empty: '"Nobody near yet"', hidden: 0, moving: 0 });
});

test('the HUD shows the notices, the badge and the connection box', options, () => {
    const got = run('hud', async ({ send, wait, seen, all, calls }) => {
        calls.length = 0;
        await send({ type: 'vimp:notices', add: [{ strong: 'Picked up', text: '<b>Pistol</b>', color: '#ffd166', left: 5000 }, { strong: '', text: 'second', color: '#ffd166', left: 5000 }] });
        const notices = seen('.notice'), html = all('.notice b').length;
        await send({ type: 'vimp:status', show: true, main: 'My server', name: 'Ana', ping: '34 ms', pingColor: '#3ee0a1', version: 'v1', said: '', color: '#3ee0a1' });
        const badge = seen('#facts span').filter(Boolean);
        await wait(5100);
        const still = document.getAnimations().length, left = seen('.notice').length;
        await send({ type: 'vimp:lost', show: true, title: 'CONNECTION LOST', text: 'No answer', left: 0.5 });
        const box = [...seen('#lost h1'), ...seen('#lost p')];
        await send({ type: 'vimp:lost', show: false });
        return { notices, html, badge, still, left, box, gone: seen('#lost').length, calls };
    });
    assert.deepEqual(got, { notices: ['second', 'Picked up <b>Pistol</b>'], html: 1, badge: ['My server', 'Ana', '34 ms', 'v1'], still: 0, left: 0,
        box: ['CONNECTION LOST', 'No answer'], gone: 0, calls: [['vimp-lost-shown', '']] });
});
