"""One page, both engines: what each can do, how it feels and what it costs. No Wine and no game: this script plays
both. It shows the page on the real screen for about a minute per engine, so run it on a Mac nobody is using.

    compare.py <output folder> <name>=<path of a vimp-nui-host> [<name>=<path> ...]

COMPARE_QUICK=1 only counts frames (some 20 seconds each). A name may set variables of the host for its run:
chromium-pixels,VIMP_NUI_CEF_PIXELS=1=<path>.
"""
import json, os, pathlib, re, select, signal, socket, struct, subprocess, sys, time

here = pathlib.Path(__file__).resolve().parent
out = pathlib.Path(sys.argv[1]).resolve()
out.mkdir(parents=True, exist_ok=True)
token = 'cd' * 32
W, H = 1200, 675
quick = os.environ.get('COMPARE_QUICK') == '1'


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


class Run:
    def __init__(self, name, program, more):
        self.name, self.dir = name, out / name
        self.dir.mkdir(exist_ok=True)
        self.before = set(ps())
        self.log = (self.dir / 'host.log').open('wb')
        env = {k: v for k, v in os.environ.items() if k in ('HOME', 'TMPDIR', 'USER', 'LOGNAME', 'LANG', 'LC_ALL')}
        env.update(VIMP_NUI_MAC_TOKEN=token, VIMP_NUI_MAC_TEST='1', VIMP_NUI_MAC_DEBUG_DIR=str(self.dir), **more)
        t = time.time()
        self.proc = subprocess.Popen([program], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=self.log, env=env)
        assert select.select([self.proc.stdout], [], [], 20)[0], 'the host did not start'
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
        self.shim.sendall(f'G 1 1 {self.at[0]} {self.at[1]} {W} {H} {sw} {sh}\nS F {W} {H} FE IN IE\n'.encode())
        t = time.time()
        self.game.sendall(enc(1, 'garage', 'index.html', (here / 'index.html').read_bytes()) + enc(2, 'garage', 'index.html'))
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
            if parent in mine or (pid not in self.before and ('com.apple.WebKit' in command or 'vimp-nui-host' in command)):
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
        # Last: a list that opens a menu of the system's holds the whole host until somebody closes it.
        self.click(*self.middle('select'))
        self.capture('select-open')
        step('choose in a <select>', 'Teal', lambda: (self.key(40, 0x50, extended=1), self.key(13, 0x1C, 13)), lambda s: s['select'])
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
        result['hud'] = self.load(6000 if quick else 10000)
        if quick:
            self.ask('busy')
            time.sleep(1)
            result['busy'] = self.load(6000)
            self.ask('calm')
            self.proc.send_signal(signal.SIGUSR1)
            time.sleep(1)
            return self.end(result)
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


results = {}
for pair in sys.argv[2:]:
    name, program = pair.rsplit('=', 1)
    name, *more = name.split(',')
    print('==', name, flush=True)
    try:
        results[name] = Run(name, program, dict(m.split('=', 1) for m in more)).run()
    except Exception as e:  # one engine failing must not hide the other's numbers
        results[name] = {'failed': f'{type(e).__name__}: {e}'}
        subprocess.run(['pkill', '-f', 'vimp-nui-host'], check=False)
    print(json.dumps(results[name], indent=1, ensure_ascii=False), flush=True)
    log = out / name / 'host.log'
    print(log.read_text(errors='replace')[-6000:], flush=True)
(out / 'results.json').write_text(json.dumps(results, indent=1, ensure_ascii=False))
sys.exit(any('failed' in r for r in results.values()))
