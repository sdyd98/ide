"""clangd 시험: 색인 시간, 파일 열기, 심볼 검색, 참조, 호출 관계, 정의(지역 변수 포함) 속도와 정확도.
사용: python lsp_bench.py <프로젝트 루트> <clangd.exe> <내 코드 폴더,쉼표로> [restart]
  예: python lsp_bench.py C:/work/gs clangd.exe Server,Core
이름은 출력하지 않고 시간·건수만 낸다."""
import json, os, re, subprocess, sys, threading, time

root, clangd = sys.argv[1], sys.argv[2]
# 시험 대상("내 코드") 폴더. 프로젝트 루트 아래 이름, 라이브러리 폴더는 넣지 않는다.
MINE = tuple(d for d in sys.argv[3].split(',') if d)
mode = sys.argv[4] if len(sys.argv) > 4 else 'fresh'


def uri(path):
    return 'file:///' + path.replace('\\', '/')


def from_uri(u):
    return u[len('file:///'):].replace('/', '\\')


class Client:
    def __init__(self):
        log = open(os.path.join(root, '..', 'clangd-%s.log' % mode), 'w')
        self.p = subprocess.Popen([clangd, '--background-index', '--compile-commands-dir=' + root,
                                   '-j=16', '--log=error', '--pch-storage=memory', '--header-insertion=never'],
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=log)
        self.next_id = 0
        self.pending = {}
        self.lock = threading.Lock()
        self.progress = {}  # token -> (begin, end, last_pct)
        self.diag_time = {}
        threading.Thread(target=self.reader, daemon=True).start()

    def send(self, msg):
        body = json.dumps(msg).encode('utf-8')
        self.p.stdin.write(b'Content-Length: %d\r\n\r\n' % len(body) + body)
        self.p.stdin.flush()

    def reader(self):
        f = self.p.stdout
        while True:
            header = b''
            while not header.endswith(b'\r\n\r\n'):
                ch = f.read(1)
                if not ch:
                    return
                header += ch
            n = int(re.search(rb'Content-Length: (\d+)', header).group(1))
            msg = json.loads(f.read(n))
            if 'id' in msg and 'method' in msg:  # 서버 → 클라이언트 요청
                self.send({'jsonrpc': '2.0', 'id': msg['id'], 'result': None})
            elif 'id' in msg:
                with self.lock:
                    slot = self.pending.get(msg['id'])
                if slot:
                    slot['msg'] = msg
                    slot['ev'].set()
            elif msg.get('method') == '$/progress':
                tok = str(msg['params']['token'])
                v = msg['params']['value']
                b, e, pct = self.progress.get(tok, (None, None, 0))
                if v.get('kind') == 'begin':
                    b = time.time()
                elif v.get('kind') == 'end':
                    e = time.time()
                if 'percentage' in v:
                    pct = v['percentage']
                self.progress[tok] = (b, e, pct)
            elif msg.get('method') == 'textDocument/publishDiagnostics':
                self.diag_time.setdefault(msg['params']['uri'], time.time())

    def request(self, method, params, timeout=120):
        with self.lock:
            self.next_id += 1
            i = self.next_id
            slot = {'ev': threading.Event(), 'msg': None}
            self.pending[i] = slot
        t = time.time()
        self.send({'jsonrpc': '2.0', 'id': i, 'method': method, 'params': params})
        if not slot['ev'].wait(timeout):
            return None, timeout
        return slot['msg'].get('result'), time.time() - t

    def notify(self, method, params):
        self.send({'jsonrpc': '2.0', 'method': method, 'params': params})


def stats(label, values):
    if not values:
        print('%s: 없음' % label)
        return
    v = sorted(values)
    n = len(v)
    print('%s: %d회, 중간 %.1fms, 90%% %.1fms, 최대 %.1fms' % (
        label, n, v[n // 2] * 1000, v[min(n - 1, n * 9 // 10)] * 1000, v[-1] * 1000))


def read(path):
    raw = open(path, 'rb').read()
    try:
        return raw.decode('utf-8-sig')
    except UnicodeDecodeError:
        return raw.decode('cp949', errors='replace')


c = Client()
t_start = time.time()
c.request('initialize', {'processId': os.getpid(), 'rootUri': uri(root), 'capabilities': {
    'window': {'workDoneProgress': True},
    'textDocument': {'callHierarchy': {}, 'references': {}, 'definition': {}, 'documentSymbol': {}},
    'workspace': {'symbol': {}}}})
c.notify('initialized', {})

opened = set()
dump = {'methods': [], 'locals': []}


def open_doc(path):
    if path in opened:
        return 0.0
    opened.add(path)
    t = time.time()
    c.notify('textDocument/didOpen', {'textDocument': {'uri': uri(path), 'languageId': 'cpp', 'version': 1,
                                                       'text': read(path)}})
    # AST가 준비될 때까지 (documentSymbol이 돌아오면 준비된 것)
    c.request('textDocument/documentSymbol', {'textDocument': {'uri': uri(path)}})
    return time.time() - t


# 내 코드 파일
cpp_files = []
for d in MINE:
    for dp, _, fs in os.walk(os.path.join(root, d)):
        for f in fs:
            if f.lower().endswith(('.cpp', '.h')):
                cpp_files.append(os.path.join(dp, f))
cpp_files.sort()
first = [f for f in cpp_files if f.endswith('.cpp')][0]
first_open = open_doc(first)
print('첫 파일 열기(헤더 분석 포함): %.2fs' % first_open)

# 백그라운드 색인 끝날 때까지
deadline = time.time() + 1800
while time.time() < deadline:
    done = [v for k, v in c.progress.items() if v[1] is not None]
    running = [v for k, v in c.progress.items() if v[1] is None and v[0] is not None]
    if done and not running:
        break
    time.sleep(1)
idx = [(k, v) for k, v in c.progress.items()]
for k, (b, e, pct) in idx:
    if b and e:
        print('진행 작업 %s: %.1fs' % (k[:30], e - b))
print('시작부터 색인 끝까지: %.1fs' % (time.time() - t_start))

# 메모리
pid = c.p.pid
mem = subprocess.run(['tasklist', '/fi', 'PID eq %d' % pid, '/fo', 'csv', '/nh'], capture_output=True).stdout.decode('cp949', 'replace').strip()
print('clangd 메모리:', mem.split('","')[-1].strip('"') if mem else '?')
cache = os.path.join(root, '.cache', 'clangd', 'index')
size = sum(os.path.getsize(os.path.join(dp, f)) for dp, _, fs in os.walk(cache) for f in fs) if os.path.isdir(cache) else 0
print('색인 디스크: %.1f MB' % (size / 1e6))

# 심볼 검색
ws = []
counts = []
for q in ['Zone', 'Send', 'Pa', 'a', 'Update', 'Manager', 'Packet', 'Session', 'Get', 'Init']:
    r, dt = c.request('workspace/symbol', {'query': q})
    ws.append(dt)
    counts.append(len(r or []))
stats('심볼 검색', ws)
print('  결과 건수:', counts)

# 대상: 내 코드의 메서드 정의
def_re = re.compile(r'^(?![\s/#])[\w:<>\*&\s,]*?\b(\w+)::(~?\w+)\s*\(')
targets = []
for f in cpp_files:
    if not f.endswith('.cpp'):
        continue
    for ln, line in enumerate(read(f).split('\n')):
        m = def_re.match(line)
        if m and not line.rstrip().endswith(';') and m.group(1) not in ('std', 'boost', 'net', 'asio') and not line.strip().startswith(('//', 'return', 'if', 'else')):
            targets.append((f, ln, m.start(2)))
print('메서드 정의 %d개 중 %d개 시험' % (len(targets), min(40, len(targets))))
step = max(1, len(targets) // 40)
targets = targets[::step][:40]

open_t, ref_t, ref_n, inc_t, inc_n, out_t, out_n = [], [], [], [], [], [], []
for f, ln, col in targets:
    dt = open_doc(f)
    if dt:
        open_t.append(dt)
    pos = {'textDocument': {'uri': uri(f)}, 'position': {'line': ln, 'character': col}}
    r, dt = c.request('textDocument/references', dict(pos, context={'includeDeclaration': False}))
    ref_t.append(dt)
    ref_n.append(len(r or []))
    dump['methods'].append({'file': os.path.relpath(f, root), 'line': ln, 'col': col,
                            'refs': [[os.path.relpath(from_uri(l['uri']), root), l['range']['start']['line'],
                                      l['range']['start']['character']] for l in (r or [])]})
    items, _ = c.request('textDocument/prepareCallHierarchy', pos)
    if items:
        r, dt = c.request('callHierarchy/incomingCalls', {'item': items[0]})
        inc_t.append(dt)
        inc_n.append(len(r or []))
        r, dt = c.request('callHierarchy/outgoingCalls', {'item': items[0]})
        out_t.append(dt)
        out_n.append(len(r or []))
stats('파일 열기(AST 준비)', open_t)
stats('참조 찾기', ref_t)
print('  건수 중간 %s, 최대 %s' % (sorted(ref_n)[len(ref_n) // 2] if ref_n else '-', max(ref_n or [0])))
stats('부르는 곳(incoming)', inc_t)
print('  건수 최대 %s' % max(inc_n or [0]))
stats('부르는 대상(outgoing)', out_t)
print('  건수 최대 %s' % max(out_n or [0]))

# 지역 변수: 선언 뒤에 나오는 사용 위치에서 정의로 → 선언 줄이 맞는지
decl_re = re.compile(r'^\s+(?:const\s+)?(?:auto|int|int32|int64|uint32|uint64|float|double|bool|size_t|std::\w+(?:<[^;=()]*>)?|\w+)\s*[\*&]*\s+(\w+)\s*(?:=|\{|;|\()')
checks = []
for f in cpp_files:
    if not f.endswith('.cpp'):
        continue
    lines = read(f).split('\n')
    for ln, line in enumerate(lines):
        m = decl_re.match(line)
        if not m or line.strip().startswith(('return', 'delete', 'else', '//')):
            continue
        name = m.group(1)
        if name in ('return', 'const', 'new', 'delete'):
            continue
        for k in range(ln + 1, min(ln + 30, len(lines))):
            mm = re.search(r'\b%s\b' % re.escape(name), lines[k])
            if mm and not lines[k].strip().startswith('//'):
                checks.append((f, ln, m.start(1), k, mm.start()))
                break
step = max(1, len(checks) // 60)
checks = checks[::step][:60]
def_t, ok, misses = [], 0, []
for f, dl, dc, ul, uc in checks:
    open_doc(f)
    r, dt = c.request('textDocument/definition', {'textDocument': {'uri': uri(f)}, 'position': {'line': ul, 'character': uc}})
    def_t.append(dt)
    locs = r if isinstance(r, list) else ([r] if r else [])
    dump['locals'].append({'file': os.path.relpath(f, root), 'use_line': ul, 'use_col': uc,
                           'clangd': [[os.path.relpath(from_uri(l.get('uri', l.get('targetUri', ''))), root),
                                       (l.get('range') or l.get('targetSelectionRange'))['start']['line']] for l in locs]})
    if any(from_uri(l.get('uri', l.get('targetUri', ''))).lower() == f.lower() and
           (l.get('range') or l.get('targetSelectionRange'))['start']['line'] == dl for l in locs):
        ok += 1
    else:
        got = [((from_uri(l.get('uri', l.get('targetUri', ''))).lower() == f.lower()),
                (l.get('range') or l.get('targetSelectionRange'))['start']['line'] - dl) for l in locs]
        lines = read(f).split('\n')
        misses.append((got, lines[dl].strip()[:70], lines[ul].strip()[:70]))
print('지역 변수 정의로 이동: %d곳 중 %d곳 선언 줄과 맞음' % (len(checks), ok))
stats('정의로 이동(지역 변수)', def_t)
for m in misses[:12]:
    print('  안 맞음:', m)

json.dump(dump, open(os.path.join(root, '..', 'clangd-answers.json'), 'w', encoding='utf-8'), indent=1)
c.request('shutdown', None)
c.notify('exit', None)
time.sleep(1)
try:
    c.p.kill()
except Exception:
    pass
