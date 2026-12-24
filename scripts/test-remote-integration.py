#!/usr/bin/env python3
"""Load the shell integration through real ssh servers of several ages, in Docker containers.

    CLARITTY_WRITE_INTEGRATION=target/integration cargo test -p alacritty write_integration -- --ignored
    scripts/test-remote-integration.py target/integration/claritty/shell-integration-*

    scripts/test-remote-files.sh

The second one uses the same servers for the connection behind links to files, see `real_ssh` in
alacritty/src/claritty/remote/tests/ssh.rs. The directory can also be $CLARITTY_SHELL_INTEGRATION_DIR of a running Claritty. A bash on this machine
runs in a stand-in for the terminal, which answers the questions of the scripts. Images are kept for the
next run, containers and the network are not. Needs docker, ssh, bash and Python 3.9.
"""
import fcntl, os, pathlib, pty, re, select, shutil, struct, subprocess, sys, tempfile, termios, time

USERS = r'''
for s in bash zsh sh fish tcsh dash; do
  p=$(command -v $s 2>/dev/null) || continue
  grep -q "^$p$" /etc/shells || echo $p >> /etc/shells
  adduser -D -s $p u$s 2>/dev/null || useradd -m -s $p u$s
done
for h in /home/u*; do
  u=${h#/home/}; usermod -p '*' $u 2>/dev/null || sed -i "s/^$u:!/$u:*/" /etc/shadow
  mkdir -p $h/.ssh; cp /tmp/key.pub $h/.ssh/authorized_keys; cp /tmp/key $h/.ssh/id_ed25519
  printf 'StrictHostKeyChecking no\nUserKnownHostsFile /dev/null\nLogLevel ERROR\n' > $h/.ssh/config
  chown -R $u $h/.ssh; chmod 700 $h/.ssh; chmod 600 $h/.ssh/*
done
rm -f /etc/nologin /run/nologin; mkdir -p /run/sshd /var/run/sshd /etc/dropbear; ssh-keygen -A
echo MOTD-of-the-host > /etc/motd
printf '#!/bin/sh\n[ -z "$SSH_ORIGINAL_COMMAND" ] || { echo "%% Invalid input"; exit 1; }\necho "router> bye"; exit 3\n' > /opt/router
chmod 755 /opt/router
'''
SSHD = 'CMD /usr/sbin/sshd -p 2222 -o ForceCommand=/opt/router; exec /usr/sbin/sshd -D -e'
COPY = 'COPY key key.pub users.sh /tmp/\nRUN sh /tmp/users.sh\n'
ARCHIVE = ("printf 'deb http://archive.debian.org/debian buster main\\ndeb http://archive.debian.org/"
           "debian-security buster/updates main\\n' > /etc/apt/sources.list")
VAULT = ("sed -i 's/^mirrorlist/#mirrorlist/;s|^#baseurl=http://mirror.centos.org|"
         "baseurl=http://vault.centos.org|' /etc/yum.repos.d/*.repo")
IMAGES = {
    'debian10': f'FROM debian:10\nRUN {ARCHIVE}; apt-get -o Acquire::Check-Valid-Until=false update '
                f'&& apt-get install -y openssh-server zsh fish tcsh procps\n{COPY}{SSHD}',
    'centos7': f'FROM centos:7\nRUN {VAULT}; yum install -y openssh-server openssh-clients zsh\n{COPY}{SSHD}',
    'alpine': f'FROM alpine:3\nRUN apk add --no-cache openssh bash zsh\n{COPY}{SSHD}',
    'bash32': f'FROM bash:3.2\nRUN apk add --no-cache openssh\n{COPY}{SSHD}',
    'dropbear': f'FROM alpine:3\nRUN apk add --no-cache dropbear bash openssh-keygen\n{COPY}'
                'CMD ["dropbear","-F","-E","-R"]',
}
NAME = 'claritty-ssh-test'
# Only for files. With bash 3.2 as sh, and with a user who may only write to some of the files.
FILES_IMAGES = {
    'sh32': f'FROM {NAME}:bash32\nRUN ln -sf /usr/local/bin/bash /bin/sh',
}
ROUTES = '''
ok ubash@debian10
ok uzsh@debian10
ok udash@debian10
ok ufish@debian10
ok utcsh@debian10
ok ubash@centos7
ok uzsh@alpine
ok ubash@sh32
ok ubash@dropbear
ok ubash@alpine uzsh@debian10
ok uzsh@debian10 ubash@centos7
ok ubash@centos7 utcsh@debian10
ok ufish@debian10 ubash@sh32
ok ubash@debian10 uzsh@alpine ubash@centos7
denied nobody@debian10
denied ubash@alpine nobody@debian10
gone ubash@no-such-host
gone ubash@debian10 ubash@no-such-host
router ubash@debian10
'''
OSC = re.compile(rb'\x1b\]([^\x07\x1b]*)(?:\x07|\x1b\\)')


def docker(*args, **kwargs):
    return subprocess.run(['docker', *args], check=True, capture_output=True, text=True, **kwargs).stdout


class Terminal:
    """Runs a program, types into it, and tracks scopes."""

    def __init__(self, command, env):
        self.pid, self.fd = pty.fork()
        if self.pid == 0:
            os.execvpe(command[0], command, env)
        fcntl.ioctl(self.fd, termios.TIOCSWINSZ, struct.pack('HHHH', 40, 250, 0, 0))
        self.buffer, self.parsed, self.state, self.connected = b'', 0, {}, {}
        self.here = None

    def handle(self, text):
        if not text.startswith('133;P;k=scope;'):
            return
        what, _, facts = text[14:].partition('=')
        facts = dict(fact.split('=', 1) for fact in facts.split('&') if '=' in fact)
        scope = facts.get('id')
        if what == 'enter':
            self.state[scope] = 'none'
        elif what == 'up' and self.state.get(scope) == 'none':
            self.state[scope], self.connected[scope] = 'auth', time.time()
        elif what == 'ready' and scope in self.state:
            self.state[scope] = 'ready' + facts['si']
        elif what == 'here':
            self.here = (scope, facts.get('shell'))
        elif what == 'ask' and scope in self.state:
            state = ['none', 'auth', 'ready'].index(self.state[scope].rstrip('01'))
            age = min(int(time.time() - self.connected.get(scope, time.time())), 255)
            # A cursor key per bit, see `report` in claritty_core/src/scope.rs.
            bits = f'{int(facts["n"]):016b}{state:08b}{age:08b}1'
            os.write(self.fd, ''.join('\x1b[C' if bit == '1' else '\x1b[D' for bit in bits).encode())

    def read(self, timeout):
        if not select.select([self.fd], [], [], timeout)[0]:
            return False
        try:
            self.buffer += os.read(self.fd, 65536)
        except OSError:
            sys.exit('The shell is gone')
        for match in OSC.finditer(self.buffer, self.parsed):
            self.handle(match[1].decode('utf8', 'replace'))
            self.parsed = match.end()
        return True

    def run(self, line, quiet=1.0, limit=30):
        """Type a line, wait until nothing comes for a while, and return what was printed."""
        start, begin = len(self.buffer), time.time()
        os.write(self.fd, line.encode() + b'\n')
        last = time.time()
        while time.time() - last < quiet and time.time() - begin < limit:
            if self.read(0.1):
                last = time.time()
        text = OSC.sub(b'', self.buffer[start:]).decode('utf8', 'replace')
        text = re.sub(r'\x1b[\[(][0-9;?>=]*[ -/]*[@-~]|\x1b[=>]|\r', '', text)
        return text


failures = 0


def check(what, passed, detail=''):
    global failures
    failures += not passed
    print(('ok    ' if passed else 'FAILED'), what)
    if not passed:
        print('    ' + detail.replace('\n', '\n    '))


def cases(terminal, state):
    probe = "echo R=$0=$? T=$(ls -d /tmp/claritty-ssh.* /dev/shm/claritty-ssh.* 2>/dev/null | wc -l)"

    def enter(target, shell, what=''):
        text = terminal.run(f'ssh {target}')
        connected = list(terminal.state.values())[-1]
        check(f'{what}{target}: loaded', connected == 'ready1', f'{connected}\n{text}')
        check(f'{what}{target}: motd once', text.count('MOTD-of-the-host') == 1, text)
        text = terminal.run(probe)
        check(f'{what}{target}: login shell, nothing left', re.search(rf'R=-{shell}=0 T= *0\b', text), text)
        text = terminal.run("printf 'E=%s=\\n' \"$(env | grep -c CLARITTY_SI_)\"")
        check(f'{what}{target}: clean environment', 'E=0=' in text, text)
        rows = []
        for command in ('ls', 'cd /', 'ls', 'no-such-command', '', '', 'cd h\x03'):
            start = len(terminal.buffer)
            terminal.run(command)
            rows.append(terminal.buffer.count(b'\x1b]133;P;k=c\x07', start))
        check(f'{what}{target}: context rows for changes only', rows == [0, 1, 0, 0, 0, 0, 0], str(rows))

    def leave(status, what):
        terminal.run(f'exit {status}')
        text = terminal.run('echo S=$?=')
        check(f'{what}: exit status', f'S={status}=' in text, text)

    for host in ('debian10', 'centos7', 'alpine', 'bash32'):
        for shell in ('bash', 'zsh'):
            if (host, shell) != ('bash32', 'zsh'):
                enter(f'u{shell}@{host}', shell)
                leave(5, f'u{shell}@{host}')

    chain = ['ubash@centos7', 'uzsh@debian10', 'ubash@bash32', 'uzsh@alpine']
    for depth, target in enumerate(chain):
        enter(target, target[1:].split('@')[0], f'hop {depth + 1}, ')
    for depth in range(len(chain), 0, -1):
        leave(depth + 10, f'hop {depth}')

    for target, prompt in [('ush@debian10', r'\$'), ('udash@alpine', ''), ('ufish@debian10', '>'), ('utcsh@debian10', '')]:
        if 'udash' in target:
            continue
        text = terminal.run(f'ssh {target}', quiet=2)
        connected = list(terminal.state.values())[-1]
        check(f'{target}: plain', connected == 'ready0' and re.search(prompt, text), f'{connected}\n{text}')
        leave(4, target)

    message = 'did not accept the shell integration'
    text = terminal.run('ssh -p 2222 ubash@debian10', quiet=3)
    check('router: connected again', message in text and 'router> bye' in text, text)
    text = terminal.run('ssh -p 2222 ubash@debian10', quiet=3)
    check('router: remembered', message not in text and 'router> bye' in text, text)
    remembered = (state / 'claritty/remote-refused').read_text()
    check('router: in the file', re.search(r'^\d+ ubash@[0-9.]+:2222$', remembered, re.M), remembered)
    text = terminal.run('ssh ubash@dropbear', quiet=3)
    check('dropbear: connected again', message in text, text)
    text = terminal.run('echo R=$0=')
    check('dropbear: a shell', 'R=-bash=' in text, text)
    leave(6, 'dropbear')

    text = terminal.run('ssh -o ControlMaster=auto -o ControlPersist=20 -o "ControlPath=$HOME/%C" uzsh@alpine')
    leave(7, 'first of a shared connection')
    enter('-o "ControlPath=$HOME/%C" uzsh@alpine', 'zsh', 'shared connection, ')
    leave(8, 'second of a shared connection')
    terminal.run('ssh -O exit -o "ControlPath=$HOME/%C" uzsh@alpine')

    encoded = docker('exec', f'{NAME}-bash32', 'bash', '-c', '''
        eval "$(sed -n '/^    _claritty_encode() {/,/^    }/p' /tmp/claritty.bash)"
        _claritty_encode "$1"; printf %s "$_claritty_reply"''', 'bash', 'a ä❯/')
    check('bash 3.2: encoding', encoded == 'a%20%C3%A4%E2%9D%AF/', encoded)


def files(binary, work, env):
    """Everything there is to test is in the program."""
    env = {**env, 'CLARITTY_TEST_ROUTES': ROUTES.strip(), 'TMPDIR': str(work)}
    names = ['claritty::remote::tests::ssh::real_ssh', '--exact', '--ignored', '--nocapture']
    check('files over ssh', subprocess.run([binary, *names], env=env).returncode == 0)


def main():
    is_files = sys.argv[1] == '--files'
    if is_files:
        del sys.argv[1]
        IMAGES.update(FILES_IMAGES)
    source = pathlib.Path(sys.argv[1]).resolve()
    work = pathlib.Path(tempfile.mkdtemp(prefix='claritty-remote-'))
    keys = pathlib.Path(__file__).resolve().parent.parent / 'target' / NAME
    started = []
    try:
        # The key is part of the images, so it is kept with them.
        keys.mkdir(mode=0o700, parents=True, exist_ok=True)
        if not (keys / 'key').exists():
            subprocess.run(['ssh-keygen', '-qt', 'ed25519', '-N', '', '-C', NAME, '-f', keys / 'key'], check=True)
        (keys / 'users.sh').write_text(USERS)
        docker('network', 'create', NAME)
        config = ''
        for host, dockerfile in IMAGES.items():
            print('building', host, flush=True)
            subprocess.run(['docker', 'build', '-q', '-t', f'{NAME}:{host}', '-f', '-', keys], check=True,
                           input=dockerfile, text=True, stdout=subprocess.DEVNULL)
            docker('run', '-d', '--name', f'{NAME}-{host}', '--hostname', host, '--network', NAME,
                   '--network-alias', host, f'{NAME}:{host}')
            started.append(f'{NAME}-{host}')
            address = docker('inspect', '-f', '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}',
                             started[-1]).strip()
            config += f'Host {host}\n HostName {address}\n'
        if not is_files:
            docker('cp', str(source / 'claritty.bash'), f'{NAME}-bash32:/tmp/claritty.bash')
        time.sleep(2)

        # Without a home of its own, ssh would read the configuration of the user.
        (work / 'config').write_text(f'{config}Host *\n IdentityFile {keys}/key\n IdentitiesOnly yes\n'
                                     ' StrictHostKeyChecking no\n UserKnownHostsFile /dev/null\n LogLevel ERROR\n')
        (work / 'bin').mkdir()
        ssh = work / 'bin/ssh'
        ssh.write_text(f'#!/bin/sh\nexec {shutil.which("ssh")} -F {work}/config "$@"\n')
        ssh.chmod(0o755)
        (work / 'rc').write_text(f"PS1='local> '; PATH={work}/bin:$PATH\nsource {source}/claritty.bash\n")
        env = {'HOME': str(work), 'PATH': f'{work}/bin:{os.environ["PATH"]}', 'TERM': 'xterm-256color',
               'SHELL': '/bin/sh', 'LANG': 'C.UTF-8', 'CLARITTY_SHELL_INTEGRATION_DIR': str(source),
               'CLARITTY_PROMPT': 'managed', 'CLARITTY_PROMPT_SYMBOL': '❯', 'CLARITTY_CONTEXT_ROWS': '1',
               'XDG_STATE_HOME': str(work / 'state')}
        if is_files:
            return files(source, work, env)
        terminal = Terminal(['bash', '--rcfile', str(work / 'rc'), '-i'], env)
        terminal.run('true')
        cases(terminal, work / 'state')
    finally:
        if started:
            docker('rm', '-f', *started)
        subprocess.run(['docker', 'network', 'rm', NAME], capture_output=True)
        shutil.rmtree(work)


main()
sys.exit(f'{failures} failed' if failures else 0)
