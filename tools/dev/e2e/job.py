"""Drives the real launcher in the test VM: see tools/dev/e2e.sh.

The launcher starts with an empty library and one native game, whose program is
a script with the canary. A second start hands a deep link to the first one. The
game must run in the sandbox, its save must be backed up at its end, and a newer
backup must be restored before the next start. Before that, it takes over the
profile of an Electron app that still quits.
"""
import glob, importlib.util, json, os, re, signal, socket, struct, subprocess, sys, threading, time

home = os.environ["HOME"]
here = os.getcwd()
env = dict(os.environ, DISPLAY=":5", HYDRA_SECRET_CANARY="never inherit")
env.pop("WAYLAND_DISPLAY", None)
hosts, failures = set(), []


def check(ok, what):
    print(("ok   " if ok else "FAIL ") + what, flush=True)
    if not ok:
        failures.append(what)


def wait(what, probe, limit=60):
    end = time.time() + limit
    while time.time() < end:
        found = probe()
        if found:
            return found
        time.sleep(0.2)
    check(False, f"{what} within {limit} s")
    return None


def serve(client):
    """A CONNECT proxy that writes down the name of each host."""
    try:
        head = b""
        while b"\r\n\r\n" not in head:
            part = client.recv(4096)
            if not part:
                return
            head += part
        method, target = head.split(b" ")[:2]
        name = target.decode().split("://")[-1].split("/")[0]
        hosts.add(name)
        host, _, port = name.partition(":")
        if method != b"CONNECT":
            return client.close()
        remote = socket.create_connection((host, int(port or 443)), 10)
        client.sendall(b"HTTP/1.1 200 OK\r\n\r\n")

        def copy(a, b):
            try:
                while data := a.recv(65536):
                    b.sendall(data)
            except OSError:
                pass
            for end in (a, b):
                try:
                    end.shutdown(socket.SHUT_RDWR)
                except OSError:
                    pass

        threading.Thread(target=copy, args=(client, remote), daemon=True).start()
        copy(remote, client)
    except OSError:
        client.close()


proxy = socket.create_server(("127.0.0.1", 0))
threading.Thread(
    target=lambda: [threading.Thread(target=serve, args=(proxy.accept()[0],), daemon=True).start() for _ in iter(int, 1)],
    daemon=True,
).start()
for name in ("HTTPS_PROXY", "HTTP_PROXY"):
    env[name] = f"http://127.0.0.1:{proxy.getsockname()[1]}"

GAME = """#!/bin/bash
save=~/.local/share/Game
mkdir -p "$save"
cat "$save/slot" > seen 2>/dev/null
echo "$1" > "$save/slot"
./canary > /dev/null
python3 -I x11.py window-id 2> window-error &
touch started
sleep "$2"
"""


def profile(name, slot, seconds, storage=None, marker=None, saved=None):
    data = f"{home}/.config/{name}"
    folder = f"{data}/Downloads/game"
    os.makedirs(folder)
    os.makedirs(f"{data}/ludusavi")
    with open(f"{data}/ludusavi/manifest.yaml", "w") as file:
        file.write('"1":\n  files:\n    <home>/.local/share/Game: { tags: [save] }\n')
    with open(f"{folder}/run.sh", "w") as file:
        file.write(GAME)
    os.chmod(f"{folder}/run.sh", 0o755)
    subprocess.run(["cp", f"{here}/hydra-sandbox-canary", f"{folder}/canary"], check=True)
    subprocess.run(["cp", f"{here}/x11.py", folder], check=True)
    if saved:
        path = f"{data}/sandbox-homes/steam_1/.local/share/Game"
        os.makedirs(path)
        with open(f"{path}/slot", "w") as file:
            file.write(saved)
    game = {
        "title": "Canary", "shop": "steam", "objectId": "1", "isDeleted": False,
        "executablePath": f"{folder}/run.sh", "launchOptions": f"{slot} {seconds}",
        "automaticCloudSync": True, "playTimeInMilliseconds": 0, "lastTimePlayed": None,
        "lastSyncedBackupAt": marker,
    }
    records = {"": {"userPreferences": {"language": "en", "backupLocalPath": storage}}, "games": {"steam:1": game}}
    if not storage:
        del records[""]["userPreferences"]["backupLocalPath"]
    with open(f"{data}.json", "w") as file:
        json.dump(records, file)
    subprocess.run([f"{here}/sample_profile", data, f"{data}.json"], check=True)
    return data, folder


def launcher(data, *args):
    own = dict(env, HYDRA_USER_DATA=data, HYDRA_ELECTRON_USER_DATA=f"{home}/none")
    log = open(f"{data}.log", "ab")
    return subprocess.Popen([f"{here}/hydra", *args], env=own, stdout=log, stderr=log, cwd=here)


def update_from_electron():
    """The updater of the Electron app starts the new file while the old app quits."""
    old, _ = profile("old", "x", 1)
    new = f"{home}/.config/new"
    own = dict(env, HYDRA_USER_DATA=new, HYDRA_ELECTRON_USER_DATA=old, APPIMAGE_SILENT_INSTALL="true")
    if open(f"{here}/hydra", "rb").read(11)[8:] == b"AI\x02":
        start = subprocess.run([f"{here}/hydra"], env=dict(own, APPIMAGE_EXIT_AFTER_INSTALL="true"), timeout=20)
        check(start.returncode == 0 and not os.path.exists(new), "an install at the end of the Electron app starts nothing")
    socket_of_old = socket.socket(socket.AF_UNIX)
    socket_of_old.bind(f"{old}/SingletonSocket")
    socket_of_old.listen(100)
    with open(f"{home}/.config/new.log", "ab") as log:
        app = subprocess.Popen([f"{here}/hydra", "--hidden", "--accept-electron-import"], env=own, stdout=log, stderr=log)
    time.sleep(4)
    done = f"{new}/electron-import.done"
    check(app.poll() is None and not os.path.exists(done), "the new launcher waits while the Electron app quits")
    socket_of_old.close()
    check(bool(wait("the import of the Electron profile", lambda: os.path.exists(done), 20)), "then it imports the profile")
    time.sleep(3)
    check(app.poll() is None, "and it runs")
    app.terminate()
    app.wait(20)


def children(pid):
    found = []
    for task in glob.glob(f"/proc/{pid}/task/*/children"):
        try:
            names = open(task).read().split()
        except OSError:  # it ended in the meantime
            continue
        for child in names:
            found += [int(child)] + children(int(child))
    return found


def judge(folder):
    reports = glob.glob(f"{folder}/canary-*.json")
    check(len(reports) == 1, f"the canary wrote one report ({len(reports)})")
    if not reports:
        return
    report = json.load(open(reports[0]))
    own = {n: os.stat(f"/proc/self/ns/{n}").st_ino for n in ("user", "pid", "net", "ipc", "mnt")}
    check(all(report["namespaces"][n] not in (0, own[n]) for n in own), "the game has its own namespaces")
    check(all(set(c) == {"0"} for c in report["capabilities"]), "the game has no capabilities")
    check(report["seccomp"] == "2" and report["no_new_privs"] == "1", "the game has the system call filter")
    check("HYDRA_SECRET_CANARY" not in report["environment"], "the game sees no secret of the launcher")


def size(path):
    """The width and the height of a JPEG file."""
    data, at = open(path, "rb").read(), 2
    while data[at + 1] not in (0xC0, 0xC2):
        at += 2 + struct.unpack_from(">H", data, at + 2)[0]
    return struct.unpack_from(">HH", data, at + 5)[::-1]


def screenshot(folder, log):
    """F10 over the window of the sandboxed game stores a local picture of it."""
    spec = importlib.util.spec_from_file_location("x11", f"{here}/x11.py")
    x11 = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(x11)
    if not wait("the window of the game", lambda: os.path.exists(f"{folder}/window-id") and open(f"{folder}/window-id").read(), 10):
        return print(open(f"{folder}/window-error").read())
    # a key before the launcher listens is lost
    listens = lambda: "Screenshot input started" in open(log, errors="replace").read()
    print("measure: the launcher listens when the window opens:", listens())
    wait("the launcher listens for the screenshot key", listens, 15)
    os.environ["DISPLAY"] = env["DISPLAY"]
    x11.press_f10_in(int(open(f"{folder}/window-id").read()))
    found = wait("a screenshot of the sandboxed game", lambda: glob.glob(f"{home}/Pictures/Hydra/**/*.jpeg", recursive=True), 15)
    if found:
        # the size of the window: the rest of the screen is not in the picture
        check(size(found[0]) == (640, 400), f"the screenshot has only the window of the game {size(found[0])}")


def run(name, slot, seconds, **options):
    data, folder = profile(name, slot, seconds, **options)
    app = launcher(data, "--hidden")
    # the lock file exists when the launcher can take a link
    time.sleep(4)
    check(app.poll() is None, f"{name}: the launcher runs")
    second = launcher(data, "hydralauncher://run?shop=steam&objectId=1")
    check(second.wait(30) == 0, f"{name}: a second start hands its link over")
    wait(f"{name}: the game", lambda: os.path.exists(f"{folder}/started"))
    return data, folder, app


subprocess.Popen(["Xvfb", ":5", "-screen", "0", "1280x800x24"], stderr=subprocess.DEVNULL)
time.sleep(1)
try:
    update_from_electron()
    data, folder, app = run("one", "first", 7)
    judge(folder)
    text = subprocess.run(["ss", "-lntuxp"], capture_output=True, text=True).stdout
    listeners = sorted({" ".join(l.split()[:1] + l.split()[4:5]) for l in text.splitlines() if f"pid={app.pid}," in l})
    print("measure: listeners", listeners)
    abstract = [l.split()[-1] for l in open("/proc/net/unix") if "@" in l and "hydra" in l.lower()]
    check(not abstract, f"no abstract socket {abstract}")
    maps = {l.split()[-1] for l in open(f"/proc/{app.pid}/maps") if ".so" in l}
    libraries = sorted({re.sub(r"\.so.*", "", os.path.basename(m)) for m in maps})
    bad = [l for l in libraries if re.match(r"lib(av|sw|dav1d|webkit|javascriptcore)", l)]
    check(not bad, f"no media decoder or browser engine in the launcher {bad}")
    print("measure: libraries", " ".join(libraries))
    names = sorted({open(f"/proc/{p}/comm").read().strip() for p in children(app.pid) if os.path.exists(f"/proc/{p}")})
    print("measure: child programs", names)
    storage = f"{data}/Backups"
    wait("a backup after the end", lambda: glob.glob(f"{storage}/**/*.tar*", recursive=True))
    app.terminate()
    app.wait(20)

    # Another device: an old marker and older saves. The backup comes first.
    data, folder, app = run("two", "second", 60, storage=storage, marker="2020-01-01T00:00:00.000Z", saved="old\n")
    seen = open(f"{folder}/seen").read().strip()
    check(seen == "first", f"the newer backup is restored before the start (saw {seen!r})")
    judge(folder)
    screenshot(folder, f"{data}.log")

    # the end of this session makes no backup, so the saves must stay marked
    def marked():
        files = [f for f in glob.glob(f"{data}/**/*.log", recursive=True) if os.path.isfile(f)]
        return any(b'"unsyncedSince":"20' in open(f, "rb").read() for f in files)
    wait("the session is marked as not backed up", marked, 15)

    # a killed launcher takes the game with it
    tree = children(app.pid)
    app.send_signal(signal.SIGKILL)
    app.wait()
    def running(pid):
        try:
            return " Z " not in open(f"/proc/{pid}/stat").read()
        except OSError:
            return False
    alive = lambda: [p for p in tree if running(p)]
    end = time.time() + 5
    while alive() and time.time() < end:
        time.sleep(0.1)
    check(len(tree) > 2 and not alive(), f"no process outlives a killed launcher ({len(tree)} were running)")
except Exception as error:
    check(False, f"{type(error).__name__}: {error}")
print("measure: contacted hosts", sorted(hosts))
if failures:
    for name in ("new", "one", "two"):
        path = f"{home}/.config/{name}.log"
        if os.path.exists(path):
            print(f"--- {name}.log\n" + open(path, errors="replace").read()[-3000:])
sys.exit(bool(failures))
