"""MSBuild의 _PrintIntellisenseInfo 출력으로 compile_commands.json을 만든다 (clangd 시험용)."""
import json, os, re, subprocess, sys, time

root = sys.argv[1]
msbuild = r"C:\Program Files\Microsoft Visual Studio\18\Insiders\MSBuild\Current\Bin\amd64\MSBuild.exe"
sln = [f for f in os.listdir(root) if f.lower().endswith('.sln')][0]
projects = []
for line in open(os.path.join(root, sln), encoding='utf-8-sig', errors='replace'):
    m = re.match(r'Project\("\{[^}]+\}"\) = "([^"]+)", "([^"]+\.vcxproj)"', line.strip())
    if m:
        projects.append((m.group(1), os.path.normpath(os.path.join(root, m.group(2)))))

entries = []
t0 = time.time()
for name, proj in projects:
    t = time.time()
    out = subprocess.run([msbuild, proj, '/nologo', '/v:m', '/t:_PrintIntellisenseInfo',
                          '/p:Configuration=Debug', '/p:Platform=x64', '/p:PlatformToolset=v145',
                          '/p:SolutionDir=' + root + '\\', '/p:SolutionName=' + sln[:-4]],
                         capture_output=True)
    text = out.stdout.decode('utf-8', errors='replace')
    files, include_path, pairs = None, '', []
    for raw in text.splitlines():
        line = raw.strip()
        if line.startswith('****** Files='):
            files = line[len('****** Files='):]
        elif line.startswith('****** CommandLine=') and files is not None:
            pairs.append((files, line[len('****** CommandLine='):]))
            files = None
        elif line.startswith('****** IncludePath='):
            include_path = line[len('****** IncludePath='):]
    proj_dir = os.path.dirname(proj)
    sys_inc = ' '.join('"/imsvc%s"' % p for p in include_path.split(';') if p.strip())
    n = 0
    for files, cmd in pairs:
        # 미리 컴파일된 헤더 옵션은 뺀다 (clangd가 MSVC pch 파일을 못 읽음)
        cmd = re.sub(r'/Y[ucl]"[^"]*"|/Y[ucl]\S*|/Fp"[^"]*"|/Fp\S*', '', cmd)
        for f in files.split(';'):
            f = f.strip()
            if not f:
                continue
            path = os.path.normpath(os.path.join(proj_dir, f))
            entries.append({'directory': proj_dir, 'file': path,
                            'command': 'cl.exe %s %s "%s"' % (cmd, sys_inc, path)})
            n += 1
    print('%-14s %4d files  %.1fs  exit=%d' % (name, n, time.time() - t, out.returncode))
    if n == 0:
        print('   ', '\n    '.join([l for l in text.splitlines() if 'error' in l.lower()][:5]))

json.dump(entries, open(os.path.join(root, 'compile_commands.json'), 'w', encoding='utf-8'), indent=1)
print('total', len(entries), 'entries', '%.1fs' % (time.time() - t0))
if entries:
    print('sample command:', entries[0]['command'][:600])
