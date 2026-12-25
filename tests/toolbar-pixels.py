"""Read a small strip of the isolated Xvfb window in the nested test."""
from ctypes import CDLL, POINTER, byref, c_char_p, c_int, c_uint, c_ulong, c_void_p
from hashlib import sha256
from sys import argv

x11 = CDLL("libX11.so.6")


def function(name, result, *args):
    fn = getattr(x11, name)
    fn.restype = result
    fn.argtypes = args
    return fn


open_display = function("XOpenDisplay", c_void_p, c_char_p)
get_image = function(
    "XGetImage", c_void_p, c_void_p, c_ulong, c_int, c_int, c_uint, c_uint, c_ulong, c_int
)
get_pixel = function("XGetPixel", c_ulong, c_void_p, c_int, c_int)
destroy_image = function("XDestroyImage", c_int, c_void_p)
close_display = function("XCloseDisplay", c_int, c_void_p)
get_geometry = function("XGetGeometry", c_int, c_void_p, c_ulong,
    POINTER(c_ulong), POINTER(c_int), POINTER(c_int), POINTER(c_uint),
    POINTER(c_uint), POINTER(c_uint), POINTER(c_uint))

display = open_display(None)
if not display:
    raise SystemExit("Could not open the test display")
try:
    root, x, y = c_ulong(), c_int(), c_int()
    window_width, window_height, border, depth = c_uint(), c_uint(), c_uint(), c_uint()
    if not get_geometry(display, int(argv[1]), byref(root), byref(x), byref(y),
                        byref(window_width), byref(window_height), byref(border), byref(depth)):
        raise SystemExit("Could not read geometry")
    mid = window_width.value // 2
    if argv[2] == "centered-emoji":
        # A😀Z: four 8px cells, symmetric around the output center.
        image = get_image(display, int(argv[1]), mid-16, 0, 32, 24, c_ulong(-1).value, 2)
        if not image:
            raise SystemExit("Could not read centered emoji")
        try:
            def colors(a,b):
                return {get_pixel(image,x,y) & 0xFFFFFF for x in range(a,b) for y in range(24)}
            bg, fg = 0x202B43, 0xEFF2F6
            colored = colors(8,24) - {bg,fg}
            raise SystemExit(not (fg in colors(0,8) and fg in colors(24,32) and
                                  any((p >> 16) & 255 > p & 255 for p in colored)))
        finally:
            destroy_image(image)
    if argv[2] == "strip-hash":
        x0, y0, width, height = map(int, argv[3:7])
        image = get_image(display, int(argv[1]), x0, y0, width, height, c_ulong(-1).value, 2)
        if not image:
            raise SystemExit("Could not read the toolbar strip")
        try:
            colors = [
                get_pixel(image, x, y) & 0xFFFFFF
                for y in range(height) for x in range(width)
            ]
            print(sha256(b"".join(color.to_bytes(3, "big") for color in colors)).hexdigest())
            raise SystemExit(0)
        finally:
            destroy_image(image)
    if argv[2] == "pixel":
        x, y = map(int, argv[3:5])
        expected = argv[5]
        image = get_image(display, int(argv[1]), x, y, 1, 1, c_ulong(-1).value, 2)
        if not image:
            raise SystemExit("Could not read the cursor pixel")
        try:
            value = get_pixel(image, 0, 0) & 0xFFFFFF
            matches = value == int(expected.lstrip("!"), 16)
            raise SystemExit(matches == expected.startswith("!"))
        finally:
            destroy_image(image)
    if argv[2] == "workspace":
        # The built-in font draws a square, opaque workspace badge at each
        # output's workspace strip. The corners must be its own configured color.
        x0, height = map(int, argv[3:5])
        bg, fg = (int(value, 16) for value in argv[5:7])
        image = get_image(display, int(argv[1]), x0, 0, height, height, c_ulong(-1).value, 2)
        if not image:
            raise SystemExit("Could not read the workspace badge")
        try:
            colors = {get_pixel(image, x, y) & 0xFFFFFF
                      for x in range(height) for y in range(height)}
            corners = {get_pixel(image, x, y) & 0xFFFFFF
                       for x in (0, height - 1) for y in (0, height - 1)}
            raise SystemExit(colors != {bg, fg} or corners != {bg})
        finally:
            destroy_image(image)
    if argv[2] == "foreground":
        height = int(argv[3])
        bg, fg = (int(value, 16) for value in argv[4:6])
        span = max(180, mid + 48 - height - 16)
        image = get_image(display, int(argv[1]), height + 16, 0, span, height, c_ulong(-1).value, 2)
        if not image:
            raise SystemExit("Could not read the text strip")
        try:
            colors = {get_pixel(image, x, y) & 0xFFFFFF
                      for x in range(span) for y in range(height)}
            raise SystemExit(colors != {bg, fg})
        finally:
            destroy_image(image)
    if argv[2] == "antialiased":
        # The built-in bitmap uses only the two exact colors. A loaded
        # outline font must produce coverage-blended text in the title strip.
        height = int(argv[3])
        bg = int(argv[4], 16)
        span = max(180, mid + 48 - height - 16)
        image = get_image(display, int(argv[1]), height + 16, 0, span, height, c_ulong(-1).value, 2)
        if not image:
            raise SystemExit("Could not read the font strip")
        try:
            colors = {get_pixel(image, x, y) & 0xFFFFFF
                      for x in range(span) for y in range(height)}
            raise SystemExit(not (bg in colors and len(colors - {bg, 0xEFF2F6}) > 3))
        finally:
            destroy_image(image)
    if argv[2] in {"split-x", "split-y"}:
        horizontal = argv[2] == "split-x"
        x, y = map(int, argv[3:])
        image = get_image(
            display, int(argv[1]), x - horizontal, y - (not horizontal),
            3 if horizontal else 1, 1 if horizontal else 3, c_ulong(-1).value, 2,
        )
        if not image:
            raise SystemExit("Could not read split boundary")
        try:
            background = {0x191919, 0x1A1A1A}
            colors = [
                get_pixel(image, i if horizontal else 0, 0 if horizontal else i) & 0xFFFFFF
                for i in range(3)
            ]
            raise SystemExit(not (
                colors[0] not in background and colors[1] in background and colors[2] not in background
            ))
        finally:
            destroy_image(image)
    black = argv[2] == "black"
    corner = argv[2] in {"corner", "toolbar-hidden"}
    clock = argv[2] == "clock"
    font_size = int(argv[4]) if clock and len(argv) > 4 else 8
    bar_height = int(argv[5]) if clock and len(argv) > 5 else 24
    width, height = (
        (int(argv[3]), int(argv[4])) if black else
        (1, 1) if corner else (16 * font_size + 8, bar_height) if clock else (max(200, mid + 64), 24)
    )
    x0 = int(argv[3]) - width if clock else 0
    image = get_image(display, int(argv[1]), x0, 0, width, height, c_ulong(-1).value, 2)
    if not image:
        raise SystemExit("Could not read the test window")
    try:
        if corner:
            pixel = get_pixel(image, 0, 0) & 0xFFFFFF
            if argv[2] == "toolbar-hidden":
                raise SystemExit(pixel in {0x202B43, 0x314533, 0x4A3753})
            raise SystemExit(pixel not in {int(value, 16) for value in argv[3:]})
        if argv[2] == "notice":
            raise SystemExit(not any(
                get_pixel(image, x, y) & 0xFFFFFF == 0xFFB49D
                for x in range(40, width) for y in range(height)
            ))
        if clock:
            # YYYY-mm-dd HH:MM occupies sixteen glyph cells; the space at
            # column ten is blank. All other cells must contain text.
            y0 = (bar_height - font_size) // 2
            fg = int(argv[6], 16) if len(argv) > 6 else 0xEFF2F6
            covered = [
                any(get_pixel(image, x, y) & 0xFFFFFF == fg
                    for x in range(column * font_size, (column + 1) * font_size)
                    for y in range(y0, y0 + font_size))
                for column in range(16)
            ]
            raise SystemExit(covered[10] or not all(covered[:10] + covered[11:]))
        if black:
            raise SystemExit(any(
                get_pixel(image, x, y) & 0xFFFFFF
                for y in range(height) for x in range(width)
            ))
        colors = [get_pixel(image, x, y) & 0xFFFFFF for y in range(24) for x in range(width)]
        if colors[0] != int(argv[2], 16) or 0xEFF2F6 not in colors:
            raise SystemExit(1)
        if len(argv) > 3:
            # The top row contains only badge backgrounds and mode background;
            # skip every workspace badge, not just the first.
            start = 8
            while start < width and colors[start] != colors[0]:
                start += 1
            start += 8
            drawn = any(colors[y * width + x] == 0xEFF2F6 for y in range(24) for x in range(start, width))
            if drawn != (argv[3] == "title"):
                raise SystemExit(1)
        print(sha256(b"".join(color.to_bytes(3, "big") for color in colors)).hexdigest())
    finally:
        destroy_image(image)
finally:
    close_display(display)
