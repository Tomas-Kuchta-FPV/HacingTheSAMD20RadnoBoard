# Rebuilds page.h after editing index.html:  python3 make_page.py path/to/index.html
import gzip, sys, pathlib
data = gzip.compress(pathlib.Path(sys.argv[1] if len(sys.argv) > 1 else pathlib.Path(__file__).parent / 'index.html').read_bytes(), 9)
out = pathlib.Path(__file__).parent / 'esp32_beacon' / 'page.h'
out.write_text('const uint8_t PAGE[] PROGMEM = {%s};\n' % ','.join(map(str, data)))
print(out, len(data), 'bytes')
