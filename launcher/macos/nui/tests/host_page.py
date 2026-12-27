"""The page host on the real screen: input, both ways it arrives, frames and what they cost. No Wine and no game: this
script plays both. It shows a page and moves the mouse for about two minutes, so run it on a Mac nobody is using.

    host_page.py <output folder> <folder with vimp-nui-host.app>
"""
import json, os, pathlib, re, select, signal, socket, struct, subprocess, sys, time

here = pathlib.Path(__file__).resolve().parent
out = pathlib.Path(sys.argv[1]).resolve()
out.mkdir(parents=True, exist_ok=True)
token = 'cd' * 32
W, H = 1200, 675
build = pathlib.Path(sys.argv[2]).resolve()


def enc(kind, *fields):
    body = bytes([kind])
    for f in fields:
        f = f.encode() if isinstance(f, str) else f
        body += struct.pack('<I', len(f)) + f
    return struct.pack('<I', len(body)) + body


def ps():
    """pid -> (parent, processor seconds, command)"""
    table = {}
    for line in subprocess.run(['ps', '-axo', 'pid=,ppid=,time=,command='], capture_output=True, text=True).stdout.splitlines():
        pid, parent, clock, command = line.split(None, 3)
        seconds = 0.0
        for part in re.split('[:-]', clock):
            seconds = seconds * 60 + float(part)
        table[int(pid)] = (int(parent), seconds, command)
    return table


def megabytes(pids):
    """The memory macOS charges each process for (what Activity Monitor shows)."""
    total, each = 0.0, {}
    text = subprocess.run(['top', '-l', '1', '-stats', 'pid,mem'], capture_output=True, text=True).stdout
    for line in text.splitlines():
        m = re.match(r'\s*(\d+)\*?\s+(\d+(?:\.\d+)?)([BKMG])', line)
        if m and int(m[1]) in pids:
            mb = float(m[2]) * {'B': 1e-6, 'K': 1 / 1024, 'M': 1, 'G': 1024}[m[3]]
            each[int(m[1])] = round(mb, 1)
            total += mb
    return round(total, 1), each


def real_input(x, y, script):
    """Events of macOS itself at a place of the screen. `script`: JavaScript with mouse(type, button) and key(code, flags)."""
    done = subprocess.run(['osascript', '-l', 'JavaScript', '-e', f"""
        ObjC.import('CoreGraphics');
        const at = {{ x: {x}, y: {y} }}, post = e => {{ $.CGEventPost($.kCGHIDEventTap, e); delay(.05); }};
        const mouse = (type, button) => post($.CGEventCreateMouseEvent($(), type, at, button));
        const click = () => {{ mouse($.kCGEventMouseMoved, 0); mouse($.kCGEventLeftMouseDown, 0); mouse($.kCGEventLeftMouseUp, 0); delay(.3); }};
        const key = (code, flags) => {{ for (const down of [true, false]) {{
            const e = $.CGEventCreateKeyboardEvent($(), code, down); $.CGEventSetFlags(e, flags); post(e); }} }};
        {script}"""], capture_output=True, text=True, timeout=30)
    if done.returncode:
        print(done.stderr)


def front():
    return subprocess.run(['osascript', '-l', 'JavaScript', '-e', "ObjC.import('AppKit'); $.NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier"],
                          capture_output=True, text=True).stdout.strip()


class Run:
    # `bar`: black bars that wide at the left and the right of the game's picture, as WinMac leaves. `self.at` and
    # W x H are always the picture.
    def __init__(self, name='page', bar=0, **more):
        self.dir = out / name
        self.dir.mkdir(exist_ok=True)
        self.before = set(ps())
        self.log = (self.dir / 'host.log').open('wb')
        env = {k: v for k, v in os.environ.items() if k in ('HOME', 'TMPDIR', 'USER', 'LOGNAME', 'LANG', 'LC_ALL')}
        env.update({'VIMP_NUI_MAC_TOKEN': token, 'VIMP_NUI_MAC_TEST': '1', 'VIMP_NUI_MAC_DEBUG_DIR': str(self.dir), **more})
        t = time.time()
        self.proc = subprocess.Popen([build / 'vimp-nui-host.app/Contents/MacOS/vimp-nui-host'], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=self.log, env=env)
        assert select.select([self.proc.stdout], [], [], 40)[0], 'the host did not start'
        port = int(self.proc.stdout.readline().split()[1])
        self.start = time.time() - t
        listener = socket.socket()
        listener.bind(('127.0.0.1', 0))
        listener.listen()
        self.shim = socket.create_connection(('127.0.0.1', port), 5)
        self.shim.sendall(f'H {token} {listener.getsockname()[1]} 88 100 1\n'.encode())
        self.game, _ = listener.accept()
        self.game.settimeout(30)
        assert self.shim.recv(1) == b'K'
        time.sleep(.3)
        screen = re.search(r'main screen: (\d+)x(\d+) points, (\d+)x', (self.dir / 'host.log').read_text())
        self.screen = [int(n) for n in screen.groups()]
        sw, sh = self.screen[:2]
        self.at = ((sw - W) // 2, (sh - H) // 2)
        self.window = (self.at[0] - bar, self.at[1], W + 2 * bar, H)
        x, y, w, h = self.window
        self.shim.sendall(f'G 1 1 {x} {y} {w} {h} {sw} {sh} {bar} 0 {W} {H}\nS F {W} {H} FE IN IE\n'.encode())
        t = time.time()
        self.game.sendall(enc(1, 'garage', 'index.html', (here / 'page.html').read_bytes()) + enc(2, 'garage', 'index.html'))
        answer = self.ask('abilities')
        self.ready = time.time() - t
        self.abilities, self.places = answer['abilities'], answer['places']
        self.game.sendall(enc(5, 'garage', '1', '1', '0'))
        time.sleep(1)

    def frame(self):
        def read(n):
            data = b''
            while len(data) < n:
                block = self.game.recv(n - len(data))
                if not block:
                    raise EOFError('the host went away')
                data += block
            return data
        body = read(struct.unpack('<I', read(4))[0])
        fields, at = [], 1
        while at < len(body):
            n = struct.unpack_from('<I', body, at)[0]
            fields.append(body[at + 4:at + 4 + n].decode())
            at += 4 + n
        return body[0], fields

    def ask(self, what, wait=30, **more):
        self.game.settimeout(wait)
        self.game.sendall(enc(4, 'garage', json.dumps({'ask': what, **more})))
        while True:
            kind, fields = self.frame()
            if kind == 13:
                print('  page:', fields[:2])
            if kind == 10 and fields[1] == 'answer':
                self.game.sendall(enc(6, fields[3], '{}'))
                return json.loads(fields[2])

    def pids(self):
        table = ps()
        mine = {self.proc.pid}
        for pid, (parent, _, command) in table.items():
            if parent in mine or (pid not in self.before and 'vimp-nui-host' in command):
                mine.add(pid)
        return {p: table[p] for p in mine if p in table}

    def load(self, ms):
        a, t = self.pids(), time.time()
        frames = self.ask('frames', ms=ms)
        b, spent = self.pids(), time.time() - t
        used = sum(b[p][1] - a.get(p, (0, 0, ''))[1] for p in b)
        return {**frames, 'processor_percent': round(100 * used / spent, 1)}

    # The game's input ring: kind, flags, modifiers | buttons << 8, a, x, y.
    def ring(self, *events):
        self.shim.sendall(''.join('I %d %d %d %d %d %d\n' % e for e in events).encode())
        time.sleep(.15)

    def key(self, vk, scan, char=0, mods=0, extended=0):
        a = vk | scan << 8 | extended << 16
        self.ring((1, 0, mods, a, char, 0))
        if char and not mods & 2:
            self.ring((3, 0, mods, char, 0, 0))
        self.ring((2, 0, mods, a, char, 0))

    def click(self, x, y, button=0):
        held = 1 << button << 8
        self.ring((4, 0, 0, 0, x, y))
        self.ring((5, 0, held, button, x, y))
        self.ring((6, 0, 0, button, x, y))

    def middle(self, place):
        x, y, w, h = self.places[place]
        return x + w // 2, y + h // 2

    def input(self):
        results = {}

        def step(label, wanted, do, read):
            self.ask('state')
            do()
            time.sleep(.3)
            try:
                state = self.ask('state', wait=6)
                got = read(state)
            except (TimeoutError, socket.timeout):
                state, got = {'seen': []}, 'no answer'
            results[label] = {'ok': got == wanted if not callable(wanted) else bool(wanted(got)), 'got': got,
                              'trusted': all(s[2] for s in state['seen']) if state['seen'] else None}

        def typed():
            self.click(*self.middle('text'))
            for vk, scan, char in ((65, 0x1E, 97), (66, 0x30, 98), (67, 0x2E, 99)):
                self.key(vk, scan, char)
        step('type abc', 'abc', typed, lambda s: s['text'])
        step('left arrow, then x', 'abxc', lambda: (self.key(37, 0x4B, extended=1), self.key(88, 0x2D, 120)), lambda s: s['text'])
        step('backspace', 'abc', lambda: self.key(8, 0x0E, 8), lambda s: s['text'])
        step('Home, then ñ', 'ñabc', lambda: (self.key(36, 0x47, extended=1), self.key(192, 0x27, 241)), lambda s: s['text'])
        step('Ctrl+A, Ctrl+C, End, Ctrl+V', 'ñabcñabc', lambda: (self.key(65, 0x1E, 1, 2), self.key(67, 0x2E, 3, 2), self.key(35, 0x4F, extended=1),
             self.key(86, 0x2F, 22, 2)), lambda s: s['text'])
        step('wheel over the list', lambda n: n > 0, lambda: (self.ring((4, 0, 0, 0, *self.middle('list'))),
             self.ring((7, 0, 0, (-120) & 0xFFFFFFFF, *self.middle('list')))), lambda s: round(s['scroll']))
        step('right click', lambda t: 'contextmenu' in t, lambda: self.click(*self.middle('list'), button=1), lambda s: [e[0] for e in s['seen']])
        x, y, w, h = self.places['range']

        def drag():
            self.ring((4, 0, 0, 0, x + w // 5, y + h // 2))
            self.ring((5, 0, 1 << 8, 0, x + w // 5, y + h // 2))
            for i in range(2, 9):
                self.ring((4, 0, 1 << 8, 0, x + w * i // 10, y + h // 2))
            self.ring((6, 0, 0, 0, x + w * 8 // 10, y + h // 2))
        step('drag the slider', lambda n: 70 <= n <= 90, drag, lambda s: s['range'])
        step('checkbox', False, lambda: self.click(*self.middle('check')), lambda s: s['check'])
        self.click(*self.middle('select'))
        self.capture('select-open')
        step('choose in a <select>', 'Teal', lambda: (self.key(40, 0x50, extended=1), self.key(13, 0x1C, 13)), lambda s: s['select'])
        return results

    def window_mode(self):
        """The game gave its in-game mode up (frame 16): the page's own window has the keyboard and the mouse. Events of
        macOS itself, so whoever runs this needs the Accessibility permission."""
        self.game.sendall(enc(16) + enc(5, 'garage', '0', '0', '0') + enc(5, 'garage', '1', '1', '0'))
        time.sleep(1)
        self.ask('state')
        x, y = (a + b for a, b in zip(self.at, self.middle('notes')))
        real_input(x, y, """
            click();
            key(0, 1 << 18); key(51, 0);          // Control+A, Backspace
            key(0, 0); key(11, 1 << 17); key(8, 0);  // a B c
            key(123, 1 << 21); key(51, 0);        // left, Backspace
            key(14, 1 << 19); key(14, 0);         // Option+e, a dead accent on the US layout, then e
            mouse($.kCGEventRightMouseDown, 1); mouse($.kCGEventRightMouseUp, 1);
        """)
        time.sleep(.5)
        state = self.ask('state')
        self.capture('window-mode')
        kinds = [e[0] for e in state['seen']]
        return {
            'keys, a command and a dead key': {'ok': state['notes'] == 'aéc', 'got': state['notes']},
            'click': {'ok': state['focus'] == 'notes' and 'click' in kinds, 'got': state['focus']},
            'right click': {'ok': 'contextmenu' in kinds, 'got': kinds[-4:]},
            'one press, one event': {'ok': kinds.count('mousedown') == 2, 'got': kinds.count('mousedown')},
        }

    def held_mouse(self):
        """The in-game mode over a window that hides and pins the cursor as WinMac does."""
        program = out / 'wine-captured-game'
        subprocess.run(['xcrun', 'swiftc', '-O', '-swift-version', '5', here / 'CapturedGame.swift', '-o', program], check=True)
        self.game.sendall(enc(5, 'garage', '0', '0', '0'))
        game = subprocess.Popen([program, *map(str, self.window)], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        os.set_blocking(game.stdout.fileno(), False)
        x, y = (a + b for a, b in zip(self.at, self.middle('notes')))
        results = {}

        def step(label, wanted, do, got):
            game.stdout.read()
            do()
            time.sleep(1)
            value = got()
            results[label] = {'ok': value == wanted, 'got': value}
        said = lambda: (game.stdout.read() or b'').decode().split()
        focus = lambda *f: self.game.sendall(enc(5, 'garage', *f))
        hidden = lambda: json.loads((self.dir / 'status.json').read_text())['hidden']
        try:
            time.sleep(2)
            step('a click in the game takes the mouse', ['captured'], lambda: real_input(x, y, 'click();'), said)
            step('the page is shown over the game', '', lambda: None, hidden)
            step('a page that only wants the keyboard leaves it', [], lambda: focus('1', '0', '0'), said)
            step('one that keeps the game\'s input too', [], lambda: focus('1', '1', '1'), said)
            step('one with the cursor frees it', ['free'], lambda: focus('1', '1', '0'), said)
            self.ask('state')
            step('and gets the real mouse and keys', 'ab', lambda: real_input(x, y, 'click(); key(0, 1 << 18); key(51, 0); key(0, 0); key(11, 0);'),
                 lambda: self.ask('state')['notes'])
            self.capture('page')
            left = self.window[0] + 10
            step('a click on a black bar stays with the page', [], lambda: real_input(left, y, 'click();'), said)
            status = json.loads((self.dir / 'status.json').read_text())
            step('the page covers the game\'s picture and not the bars', [self.at[0] - self.window[0], 0, W, H], lambda: None, lambda: status['picture'])
            step('and its own size is the picture\'s', [W, H], lambda: None, lambda: self.ask('state')['size'])
            step('without taking the game\'s mouse again', [], lambda: None, said)
            step('the game has the front after it', (['key'], str(game.pid)), lambda: focus('0', '0', '0'), lambda: (said(), front()))
            step('and takes the mouse at the next click', ['captured'], lambda: real_input(x, y, 'click();'), said)
            focus('1', '1', '0')
            time.sleep(1)
            finder = lambda: subprocess.run(['open', '-a', 'Finder'], check=True)
            step('another program hides the page', 'another program is in front', finder, hidden)
            step('and keeps the front when the page closes', False, lambda: focus('0', '0', '0'), lambda: front() in (str(game.pid), str(self.proc.pid)))
        finally:
            game.stdin.close()
            game.wait(5)
        return results

    def capture(self, label):
        time.sleep(.4)
        x, y = self.at
        subprocess.run(['screencapture', '-x', f'-R{x},{y},{W},{H}', str(self.dir / f'{label}.png')], check=False)

    def delay(self):
        times = []
        for _ in range(100):
            t = time.perf_counter()
            self.ask('ping')
            times.append(1000 * (time.perf_counter() - t))
        times.sort()
        return {'median_ms': round(times[50], 2), 'p95_ms': round(times[95], 2)}

    def run(self):
        result = {'screen': self.screen, 'seconds_to_start': round(self.start, 2), 'seconds_to_page': round(self.ready, 2), 'abilities': self.abilities}
        self.capture('page')
        self.proc.send_signal(signal.SIGUSR1)
        time.sleep(3)
        result['hud'] = self.load(10000)
        total, each = megabytes(set(self.pids()))
        result['memory_mb'], result['processes'] = total, {f'{p} {os.path.basename(c[2].split(" --")[0])}': each.get(p) for p, c in self.pids().items()}
        self.ask('busy')
        time.sleep(1)
        result['busy'] = self.load(10000)
        self.ask('calm')
        result['callback'] = self.delay()
        # A second and a third resource, as a server has: what each more costs.
        for i in (2, 3):
            self.game.sendall(enc(1, f'extra{i}', 'index.html', '<body style="background:transparent">hud') + enc(2, f'extra{i}', 'index.html'))
        time.sleep(3)
        result['memory_three_pages_mb'] = megabytes(set(self.pids()))[0]
        self.game.sendall(enc(3, 'extra2') + enc(3, 'extra3'))
        time.sleep(1)
        result['input'] = self.input()
        result['window_mode'] = self.window_mode()
        return self.end(result)

    def end(self, result):
        t = time.time()
        self.proc.stdin.close()
        try:
            self.proc.wait(5)
            result['seconds_to_end'] = round(time.time() - t, 2)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            result['seconds_to_end'] = None
        time.sleep(1)
        result['left_behind'] = [c[2][:100] for p, c in self.pids().items() if p != self.proc.pid]
        return result


runs, result = [], {}
try:
    runs.append(Run())
    result = runs[0].run()
    runs.append(Run('held-mouse', bar=40, VIMP_NUI_MAC_TEST='0', VIMP_NUI_MAC_TAKES_MOUSE='1'))
    result['held_mouse'] = runs[1].held_mouse()
    runs[1].end({})
finally:
    for run in runs:
        if run.proc.poll() is None:
            run.proc.kill()
        print((run.dir / 'host.log').read_text(errors='replace')[-6000:], flush=True)
    print(json.dumps(result, indent=1, ensure_ascii=False))
(out / 'results.json').write_text(json.dumps(result, indent=1, ensure_ascii=False))
failed = [name for part in ('input', 'window_mode', 'held_mouse') for name, step in result[part].items() if not step['ok']]
if result['left_behind'] or result['seconds_to_end'] is None:
    failed.append('it ends with everything it started')
print('FAILED: ' + ', '.join(failed) if failed else 'All input arrives.')
sys.exit(bool(failed))
