"""Runs a program on its own Windows desktop, so test windows never show up or take focus.

python hidden-desktop.py run <desktop> <log> <exe> [args...]   prints the process id
python hidden-desktop.py windows <desktop>                     lists windows: handle, process id, title
python hidden-desktop.py key <desktop> <process id> <vk hex>   sends a key press to that process's windows
python hidden-desktop.py close <desktop> <process id>          asks that process's windows to close

Everything the program starts stays on the same desktop. The desktop disappears with its last program.
"""
import ctypes as c
import ctypes.wintypes as w
import subprocess
import sys

u, k = c.WinDLL("user32", use_last_error=True), c.WinDLL("kernel32", use_last_error=True)
u.CreateDesktopW.restype = u.OpenDesktopW.restype = w.HANDLE
u.PostMessageW.argtypes = [w.HWND, w.UINT, w.WPARAM, w.LPARAM]
ALL = 0x10000000


class Startup(c.Structure):
    _fields_ = [("cb", w.DWORD), ("r", w.LPWSTR), ("desktop", w.LPWSTR), ("title", w.LPWSTR)] + [
        (n, w.DWORD) for n in ("x", "y", "xs", "ys", "xc", "yc", "fill", "flags")] + [
        ("show", w.WORD), ("cb2", w.WORD), ("r2", c.c_void_p), ("i", w.HANDLE), ("o", w.HANDLE), ("e", w.HANDLE)]


class Info(c.Structure):
    _fields_ = [("process", w.HANDLE), ("thread", w.HANDLE), ("pid", w.DWORD), ("tid", w.DWORD)]


def windows(name):
    desk, found = u.OpenDesktopW(name, 0, False, ALL), []
    if not desk:
        return found

    @c.WINFUNCTYPE(w.BOOL, w.HWND, w.LPARAM)
    def each(hwnd, _):
        pid, title = w.DWORD(), c.create_unicode_buffer(200)
        u.GetWindowThreadProcessId(hwnd, c.byref(pid))
        u.GetWindowTextW(hwnd, title, 200)
        if u.IsWindowVisible(hwnd):
            found.append((hwnd, pid.value, title.value))
        return True

    u.EnumDesktopWindows(w.HANDLE(desk), each, 0)
    return found


def run(name, log, args):
    if not u.CreateDesktopW(name, None, None, 0, ALL, None):
        raise c.WinError(c.get_last_error())
    out = open(log, "wb")
    import msvcrt
    import os
    handle = msvcrt.get_osfhandle(out.fileno())
    os.set_handle_inheritable(handle, True)
    s, p = Startup(), Info()
    s.cb, s.desktop, s.flags, s.o, s.e = c.sizeof(s), name, 0x100, handle, handle
    line = c.create_unicode_buffer(subprocess.list2cmdline(args))
    if not k.CreateProcessW(None, line, None, None, True, 0x08000000 | 0x4000, None, None, c.byref(s), c.byref(p)):
        raise c.WinError(c.get_last_error())
    print(p.pid)


if __name__ == "__main__":
    verb, name, *rest = sys.argv[1:]
    if verb == "run":
        run(name, rest[0], rest[1:])
        # The desktop needs an owner until the program has opened it.
        import time
        time.sleep(2)
    elif verb == "windows":
        for x in windows(name):
            print(*x)
    elif verb == "key":
        for hwnd, pid, _ in windows(name):
            if pid == int(rest[0]):
                scan = u.MapVirtualKeyW(int(rest[1], 16), 0) << 16
                u.PostMessageW(hwnd, 0x100, int(rest[1], 16), scan | 1)
                u.PostMessageW(hwnd, 0x101, int(rest[1], 16), scan | 0xC0000001)
    elif verb == "close":
        for hwnd, pid, title in windows(name):
            if pid == int(rest[0]) and title:  # untitled ones are helpers the program needs until it ends
                u.PostMessageW(hwnd, 0x112, 0xF060, 0)  # what the X button sends
