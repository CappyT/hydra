"""A small X11 client for the end-to-end test, with the standard library only.

`window` runs in the sandbox as the window of the game. The other functions act
for the window manager and the keyboard, which the test server does not have.
"""
import os, socket, struct, sys, time

F10 = 76


class Display:
    def __init__(self):
        number = os.environ["DISPLAY"].split(":")[1].split(".")[0]
        self.link = socket.socket(socket.AF_UNIX)
        self.link.connect(f"/tmp/.X11-unix/X{number}")
        self.link.sendall(struct.pack("<BxHHHHxx", ord("l"), 11, 0, 0, 0))
        status, length = struct.unpack("<B5xH", self.read(8))
        body = self.read(length * 4)
        if status != 1:
            raise OSError("the X server refused the connection")
        self.next = struct.unpack_from("<I", body, 4)[0]
        vendor, formats = struct.unpack_from("<H", body, 16)[0], body[21]
        self.root = struct.unpack_from("<I", body, 32 + (vendor + 3) // 4 * 4 + formats * 8)[0]

    def read(self, size):
        data = b""
        while len(data) < size:
            part = self.link.recv(size - len(data))
            if not part:
                raise OSError("the X server closed the connection")
            data += part
        return data

    def send(self, opcode, detail, body):
        body += bytes(-len(body) % 4)
        self.link.sendall(struct.pack("<BBH", opcode, detail, 1 + len(body) // 4) + body)

    def ask(self, opcode, detail, body):
        self.send(opcode, detail, body)
        while True:
            reply = self.read(32)
            if reply[0] == 0:
                raise OSError(f"X error {reply[1]}")
            if reply[0] == 1:
                return reply

    def atom(self, name):
        name = name.encode()
        return struct.unpack_from("<I", self.ask(16, 0, struct.pack("<Hxx", len(name)) + name), 8)[0]


def window(file):
    """Shows a red window with a blue corner until the end and writes its id to
    `file`. The launcher drops a picture of one colour as blank."""
    display = Display()
    own = display.next
    place = struct.pack("<IIhhHHHHI", own, display.root, 100, 100, 640, 400, 0, 1, 0)
    display.send(1, 0, place + struct.pack("<II", 2, 0xFF0000))
    corner = struct.pack("<IIhhHHHHI", own + 1, own, 320, 300, 320, 100, 0, 1, 0)
    display.send(1, 0, corner + struct.pack("<II", 2, 0x0000FF))
    display.send(9, 0, struct.pack("<I", own))
    display.send(8, 0, struct.pack("<I", own))
    display.atom("WM_NAME")  # the answer comes after the window is there
    with open(file, "w") as out:
        out.write(str(own))
    time.sleep(3600)


def press_f10_in(own):
    """Makes `own` the active window and presses the key."""
    display = Display()
    active, kind = display.atom("_NET_ACTIVE_WINDOW"), 33
    display.send(18, 0, struct.pack("<IIIBxxxII", display.root, active, kind, 32, 1, own))
    test = display.ask(98, 0, struct.pack("<Hxx", 5) + b"XTEST")
    if not test[8]:
        raise OSError("the X server has no XTEST")
    for event in (2, 3):
        display.send(test[9], 2, struct.pack("<BBxxII8xhh8x", event, F10, 0, 0, 0, 0))
        display.atom("WM_NAME")
        time.sleep(0.1)


if __name__ == "__main__":
    window(sys.argv[1])
