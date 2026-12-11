#!/usr/bin/env python3
"""Fixture builder/checker for claude-mv tests. Never touches real state.

  fixture.py build ROOT                -> creates the fixture, prints OLD
  fixture.py check ROOT MODE NEW       -> compares actual vs expected state
                                          (MODE: move | copy | orig)
  fixture.py tree ROOT [SKIP...]       -> checksum listing (for byte-identity)
  fixture.py projname PATH             -> independent re-implementation
"""
import hashlib
import json
import os
import re
import stat
import subprocess
import sys

MAXLEN = 200


def enc(p):
    return re.sub(r'[^A-Za-z0-9]', '-', p)


def jhash(s):
    b = s.encode('utf-16-le')
    h = 0
    for i in range(0, len(b), 2):
        h = (h * 31 + (b[i] | (b[i + 1] << 8))) & 0xffffffff
    return h - (1 << 32) if h >= (1 << 31) else h


def b36(x):
    d = '0123456789abcdefghijklmnopqrstuvwxyz'
    s = ''
    while True:
        x, r = divmod(x, 36)
        s = d[r] + s
        if x == 0:
            return s


def projname(p):
    e = enc(p)
    return e if len(e) <= MAXLEN else e[:MAXLEN] + '-' + b36(abs(jhash(p)))


def under(p, old):
    return p == old or p.startswith(old + '/')


def rw(p, old, new):
    return new + p[len(old):] if under(p, old) else p


def body(P, Q):
    """Raw text (already JSON-string-safe). Slots with P must be rewritten,
    slots with Q must NOT (not at a clean boundary)."""
    return ('A:%s B:%s/x C:\\"%s\\" D:\'%s\' E:%s\\\\n F:%s end '
            'K:`%s` L:(%s) M:%s, N:%s:12 O:[%s] '
            'G:%s2 H:/pre%s I:%s-x R:%s.bak S:%s_x T:%s+y J:%s'
            % (P, P, P, P, P, P, P, P, P, P, P, Q, Q, Q, Q, Q, Q, P))


def paths(root):
    root = os.path.realpath(root)
    return dict(
        root=root,
        old=os.path.join(root, 'code', 'my proj.v1'),
        sib=os.path.join(root, 'code', 'my proj.v12'),
        ch=os.path.join(root, 'ch'),
        cj=os.path.join(root, 'claude.json'),
        herdr=os.path.join(root, 'herdr', 'session.json'),
    )


def jdump(o):
    return (json.dumps(o, indent=2) + '\n').encode()


def projdir_files(ch, cwd, sid, old, cur):
    """Files of one projects dir whose owner cwd is `cwd` (original path).
    `cur` is what `old` should read as (old for original, new for expected)."""
    owner = rw(cwd, old, cur)
    pd = os.path.join(ch, 'projects', projname(owner))
    B = body(cur, old) if under(cwd, old) else body(cwd, cwd)
    f = {}
    f[os.path.join(pd, sid + '.jsonl')] = (
        '{"type":"user","cwd":"%s","sessionId":"%s","message":"%s"}\n'
        '{"type":"tool","path":"%s/%s/tool-results/r.txt"}\n' % (owner, sid, B, pd, sid)).encode()
    f[os.path.join(pd, sid, 'tool-results', 'r.txt')] = B.encode()       # no newline: \Z case
    f[os.path.join(pd, sid, 'subagents', 'agent-a1.jsonl')] = (
        '{"cwd":"%s","message":"%s"}\n' % (owner, B)).encode()
    f[os.path.join(pd, sid, 'subagents', 'agent-a1.meta.json')] = (
        '{"agentType":"x","description":"%s"}' % B).encode()
    f[os.path.join(pd, 'memory', 'MEMORY.md')] = ('# mem\n%s\n' % B).encode()
    return f


def state(root, cur, mode='move'):
    """Return {abs_path: bytes} for every generated file, for the state where
    the folder lives at `cur` (cur == old: original)."""
    P = paths(root)
    old, sib, ch = P['old'], P['sib'], P['ch']
    fam, other, glob_ = {}, {}, {}
    for cwd, sid in ((old, 's1'), (old + '/app', 's2'), (old + '/.claude/worktrees/wt1', 's3')):
        fam.update(projdir_files(ch, cwd, sid, old, cur))
    # project config files (inside the folder, and in the worktree)
    for base in ('', '/.claude/worktrees/wt1'):
        fam[cur + base + '/.mcp.json'] = jdump(
            {'mcpServers': {'x': {'command': cur + base + '/bin/x', 'args': [body(cur, old)]}}})
    fam[cur + '/.claude/settings.json'] = jdump(
        {'permissions': {'allow': ['Read(%s/**)' % cur]}, 'note': body(cur, old)})
    fam[cur + '/.claude/settings.local.json'] = jdump(
        {'permissions': {'allow': ['Bash(ls %s)' % cur]}})
    # sibling (must never change) and a no-transcript ghost dir
    other.update(projdir_files(ch, sib, 's4', old, cur))
    other[os.path.join(ch, 'projects', projname(old) + '-ghost', 'memory', 'm.md')] = \
        ('ghost %s\n' % old).encode()
    other[os.path.join(ch, 'sessions', 'other.json')] = jdump(
        {'pid': 99999, 'cwd': '/other', 'note': body(old, old)})
    # globals
    glob_[os.path.join(ch, 'sessions', 'dead.json')] = jdump(
        {'pid': 99999, 'cwd': cur + '/app', 'note': body(cur, old)})
    glob_[P['herdr']] = jdump({'version': 1, 'workspaces': [
        {'id': 'w', 'identity_cwd': cur, 'panes': [{'cwd': cur + '/app'}, {'cwd': sib}]}]})
    glob_[P['cj']] = jdump({'numStartups': 5, 'projects': {
        cur: {'allowedTools': []}, cur + '/app': {'x': 1}, sib: {'y': 2}, '/other': {}},
        'githubRepoPaths': {'a/b': [old]}})
    glob_[os.path.join(ch, 'history.jsonl')] = (
        '{"display":"%s","project":"%s"}\n' % (body(cur, old), cur) +
        '{"display":"x","project":"%s"}\n' % sib +
        '{"display":"y","project":"%s/app"}\n' % cur +
        '{"display":"z","project":"/other"}\n').encode()
    return fam, other, glob_


def write(path, data):
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, 'wb') as f:
        f.write(data)


def git(*a):
    subprocess.run(['git', '-c', 'user.email=t@t', '-c', 'user.name=t',
                    '-c', 'init.defaultBranch=main'] + list(a),
                   check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def build(root):
    os.makedirs(root, exist_ok=True)
    P = paths(root)
    old, sib = P['old'], P['sib']
    for d in (old + '/app', old + '/sub/DerivedData/x',
              old + '/sub/DerivedData/ModuleCache.noindex', old + '/Build/Foo.app/Contents',
              old + '/node_modules/x/Bar.app', sib, P['root'] + '/dest', P['root'] + '/backups'):
        os.makedirs(d, exist_ok=True)
    write(old + '/README', b'hi\n')
    write(old + '/.gitignore', b'.claude/\n.mcp.json\nDerivedData\nBuild\nnode_modules\n')
    git('-C', old, 'init', '-q')
    git('-C', old, 'add', '-A')
    git('-C', old, 'commit', '-qm', 'init')
    git('-C', old, 'worktree', 'add', '-q', old + '/.claude/worktrees/wt1', '-b', 'wt1')
    fam, other, glob_ = state(root, old)
    for d in (fam, other, glob_):
        for pth, data in d.items():
            write(pth, data)
    os.chmod(os.path.join(P['ch'], 'sessions', 'dead.json'), 0o600)
    print(old)


def check(root, mode, new):
    P = paths(root)
    old = P['old']
    exp = {}
    if mode == 'orig':
        for d in state(root, old):
            exp.update(d)
    elif mode == 'move':
        fam, other, glob_ = state(root, new)
        for d in (fam, other, glob_):
            exp.update(d)
    elif mode == 'copy':
        fam_o, other, glob_o = state(root, old)
        fam_n, _, _ = state(root, new)
        exp.update(fam_o)
        exp.update(other)
        exp.update(fam_n)
        for k, v in glob_o.items():
            if not k.endswith(('claude.json', 'history.jsonl')):
                exp[k] = v
    elif mode == 'move-herdr-running':
        fam, other, glob_ = state(root, new)
        _, _, glob_o = state(root, old)
        for d in (fam, other, glob_):
            exp.update(d)
        exp[P['herdr']] = glob_o[P['herdr']]
    bad = []
    for pth, data in sorted(exp.items()):
        try:
            got = open(pth, 'rb').read()
        except OSError:
            bad.append('MISSING %s' % pth)
            continue
        if got != data:
            bad.append('DIFFERS %s\n   got: %r\n  want: %r' % (pth, got[:400], data[:400]))
    # every file in projects dirs must be accounted for
    pr = os.path.join(P['ch'], 'projects')
    for dp, dn, fn in os.walk(pr):
        for n in fn:
            pth = os.path.join(dp, n)
            if pth not in exp:
                bad.append('UNEXPECTED %s' % pth)
    for b in bad:
        print(b)
    return 1 if bad else 0


def tree(root, skip):
    for dp, dn, fn in os.walk(root):
        dn[:] = sorted(d for d in dn if os.path.relpath(os.path.join(dp, d), root) not in skip)
        for n in sorted(dn + fn):
            p = os.path.join(dp, n)
            r = os.path.relpath(p, root)
            if r in skip:
                continue
            st = os.lstat(p)
            if stat.S_ISLNK(st.st_mode):
                print('L', r, os.readlink(p))
            elif stat.S_ISDIR(st.st_mode):
                print('D', r, oct(st.st_mode & 0o7777))
            else:
                try:
                    h = hashlib.sha256(open(p, 'rb').read()).hexdigest()[:20]
                except OSError:
                    h = 'UNREADABLE'
                print('F', r, oct(st.st_mode & 0o7777), h)


if __name__ == '__main__':
    cmd = sys.argv[1]
    if cmd == 'build':
        build(sys.argv[2])
    elif cmd == 'check':
        sys.exit(check(sys.argv[2], sys.argv[3], sys.argv[4]))
    elif cmd == 'tree':
        tree(sys.argv[2], set(sys.argv[3:]))
    elif cmd == 'projname':
        print(projname(sys.argv[2]))
