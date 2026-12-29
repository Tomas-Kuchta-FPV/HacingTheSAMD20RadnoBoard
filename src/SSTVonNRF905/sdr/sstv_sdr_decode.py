#!/usr/bin/env python3
"""Decode NRF905 SSTV pictures from an SDR IQ recording.
usage: python3 sstv_sdr_decode.py recording.complex16s   (URH, or .complex, or 16-bit .wav)
needs: pip install numpy pillow"""
import sys, re, wave, collections
import numpy as np
from PIL import Image

path = sys.argv[1]
if path.endswith('.wav'):
    w = wave.open(path); FS = w.getframerate()
    d = np.frombuffer(w.readframes(w.getnframes()), np.int16).astype(float)
else:
    m = re.search(r'(\d+)KSps', path); FS = int(m.group(1)) * 1000 if m else 300000
    d = np.fromfile(path, np.float32 if path.endswith('.complex') else np.int8).astype(float)
x = d[0::2] + 1j * d[1::2]

# find the bursts (one packet each)
e = np.convolve(np.abs(x), np.ones(int(FS / 2000)) / int(FS / 2000), 'same')
on = e > 0.5 * np.percentile(e, 99)
edges = np.flatnonzero(np.diff(on.astype(int))) + 1
bursts = [(a, b) for a, b in zip(edges, edges[1:]) if on[a] and b - a > FS * 0.005]
def crc(b):
    c=0xFFFF
    for v in b:
        c^=v<<8
        for _ in range(8): c=((c<<1)^0x1021 if c&0x8000 else c<<1)&0xFFFF
    return c
ADDR=[[0xD4,0xA1,0x5C,0x3B],[0x3B,0x5C,0xA1,0xD4]]
pats=[(np.unpackbits(np.array(a,np.uint8)),a) for a in ADDR]
def decode(a,b):
    s=x[max(0,a-60):b+60]
    n=len(s); S=np.fft.fft(s,4096 if n<4096 else 8192); 
    fr=np.fft.fftfreq(len(S),1/FS); p=np.abs(S)**2; p[np.abs(fr)>140e3]=0
    off=(fr*p).sum()/p.sum()
    s=s*np.exp(-2j*np.pi*off*np.arange(n)/FS)
    up=4; F=np.fft.fft(s); G=np.zeros(n*up,complex); h=n//2; G[:h]=F[:h]; G[-(n-h):]=F[h:]
    fg=np.fft.fftfreq(n*up,1/(FS*up)); G[np.abs(fg)>110e3]=0
    y=np.fft.ifft(G); dph=np.angle(y[1:]*np.conj(y[:-1]))
    dph-=np.median(dph[up*100:-up*100])*0
    for width in (8,6,10,12):
        m=np.convolve(dph,np.ones(width)/width,'same')
        for drift in (1.0,1.0005,0.9995,1.001,0.999):
            T=FS*up/1e5*drift
            for ph in np.arange(0,T,1.0):
                c=(m[(np.arange(ph,len(m)-1,T)).astype(int)]>0).astype(np.uint8)
                for par in (0,1):
                    bits=c[par::2]   # first chip of each Manchester pair
                    for inv in (0,1):
                        bb=bits^inv
                        for pat,ad in pats:
                            if len(bb)<308: continue
                            v=np.lib.stride_tricks.sliding_window_view(bb,32)
                            for i in np.flatnonzero((v!=pat).sum(1)<=1):
                                pk=bb[i:i+32+256+16]
                                if len(pk)<304: continue
                                by=np.packbits(pk).tobytes()
                                pl=by[4:36]
                                app = pl[0]==0xA5 and crc(pl[:30])==(pl[30]|pl[31]<<8)
                                radio = crc(bytes(ad)+pl)==int.from_bytes(by[36:38],'big')
                                if app or radio: return pl,app,radio,off,ad
    return None

packets = []
for n, (a, b) in enumerate(bursts):
    r = decode(a, b)
    if r: packets.append(r)
    if n % 200 == 199: print(f'{n + 1}/{len(bursts)} bursts', file=sys.stderr)
print(f'{len(packets)} of {len(bursts)} bursts decoded')

# the same picture format as index.html
ZIG = sorted(range(64), key=lambda k: ((k >> 3) + (k & 7), (k >> 3) if ((k >> 3) + (k & 7)) % 2 else (k & 7)))
COS = np.array([[np.sqrt((2 if u else 1) / 8) * np.cos((2 * i + 1) * u * np.pi / 16) for i in range(8)] for u in range(8)])
AC, SIZE, PER = {11: 17, 12: 39, 13: 8}, {11: 11, 12: 22, 13: 5}, {11: 2, 12: 1, 13: 4}

def block(data, kind):
    bits = ''.join(f'{v:08b}' for v in data); pos = 0
    def get(n):
        nonlocal pos
        v = int(bits[pos:pos + n], 2); pos += n; return v
    y = get(7) * 2
    cb, cr = (get(6) * 4 - 128, get(6) * 4 - 128) if kind != 13 else (0, 0)
    coef = np.zeros((8, 8))
    for i, z in enumerate(ZIG[1:1 + AC[kind]]):
        q = get(4) - 7
        coef[z >> 3, z & 7] = np.sign(q) * q * q * (6 if i < 5 else 4)
    Y = y + COS.T @ coef @ COS
    r, bl = Y + cr / 0.713, Y + cb / 0.564
    return np.clip(np.dstack([r, (Y - 0.299 * r - 0.114 * bl) / 0.587, bl]), 0, 255)

pictures, callsign = collections.OrderedDict(), ''
for pl, *_ in packets:
    kind, seq, length, data = pl[1], pl[2] | pl[3] << 8, pl[4], pl[5:30]
    if kind == 10:
        callsign = data[:length].decode(errors='replace')
        continue
    if kind not in AC or length != 25: continue
    pid, w, h = data[0], data[1], data[2]
    if not (0 < w <= 80 and 0 < h <= 80): continue
    img, got = pictures.setdefault((pid, w, h, kind), (np.full((h * 8, w * 8, 3), 40.0), set()))
    step = max(1, int(w * h * 0.618))
    while np.gcd(step, w * h) > 1: step += 1
    for m in range(PER[kind]):
        j = seq * PER[kind] + m
        if j >= w * h: break
        i = j * step % (w * h)
        img[i // w * 8:i // w * 8 + 8, i % w * 8:i % w * 8 + 8] = block(data[3 + m * SIZE[kind]:3 + (m + 1) * SIZE[kind]], kind)
        got.add(i)

if callsign: print('callsign:', callsign)
for n, ((pid, w, h, kind), (img, got)) in enumerate(pictures.items()):
    name = f'decoded_{n}.png'
    # guess missing blocks from their neighbours, as the web page does
    mean = img.reshape(h, 8, w, 8, 3).mean((1, 3))
    known = np.zeros((h, w), bool)
    for i in got: known[i // w, i % w] = True
    have = known.copy()
    while not have.all() and have.any():
        v = np.pad(mean * have[..., None], ((1, 1), (1, 1), (0, 0)))
        c = np.pad(have.astype(float), 1)
        total = v[:-2, 1:-1] + v[2:, 1:-1] + v[1:-1, :-2] + v[1:-1, 2:]
        count = c[:-2, 1:-1] + c[2:, 1:-1] + c[1:-1, :-2] + c[1:-1, 2:]
        new = ~have & (count > 0)
        mean[new] = total[new] / count[new][:, None]
        have |= new
    filled = np.where(np.repeat(np.repeat(known, 8, 0), 8, 1)[..., None], img, np.repeat(np.repeat(mean, 8, 0), 8, 1))
    Image.fromarray(filled.astype(np.uint8)).save(f'decoded_{n}_filled.png')
    Image.fromarray(img.astype(np.uint8)).save(name)
    print(f'{name}: {w * 8}x{h * 8}, {100 * len(got) / (w * h):.1f}% of the picture')
