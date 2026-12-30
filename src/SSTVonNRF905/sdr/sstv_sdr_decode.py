#!/usr/bin/env python3
"""Decode NRF905 SSTV pictures from an SDR IQ recording.
usage: python3 sstv_sdr_decode.py recording.complex16s   (URH, or .complex, or 16-bit .wav)
needs: pip install numpy pillow"""
import os, sys, re, wave, binascii, collections
from math import gcd
from concurrent.futures import ProcessPoolExecutor
import numpy as np
from PIL import Image

ADDR = [bytes([0xD4,0xA1,0x5C,0x3B]), bytes([0x3B,0x5C,0xA1,0xD4])]
# preamble as +1/-1, in the order (plain, inverted) x (address 0, address 1)
PATS = np.array([np.unpackbits(np.frombuffer(a, np.uint8)) for a in ADDR], np.float32) * 2 - 1
PATS = np.concatenate([PATS, -PATS]).T
RATE = 1_200_000          # working sample rate: 12 samples per chip

def crc(b):
    return binascii.crc_hqx(b, 0xFFFF)

def load(path):
    if path.lower().endswith('.wav'):
        with wave.open(path) as w:
            fs = w.getframerate()
            d = np.frombuffer(w.readframes(w.getnframes()), np.int16)
    else:
        m = re.search(r'(\d+(?:[._]\d+)?)([KM])Sps', path, re.I)
        fs = 300000
        if m:
            fs = round(float(m[1].replace('_', '.')) * (1000 if m[2].upper() == 'K' else 1_000_000))
        d = np.fromfile(path, np.float32 if path.endswith('.complex') else np.int8)
    d = d[:len(d) // 2 * 2].astype(np.float32)
    return d.view(np.complex64), fs

def find_bursts(x, fs):
    """one burst per packet"""
    k = int(fs / 2000)
    c = np.cumsum(np.concatenate([np.zeros(k // 2 + 1), np.abs(x), np.zeros((k - 1) // 2)]))
    e = (c[k:] - c[:-k]) / k          # moving average, much faster than np.convolve
    del c
    on = e > 0.5 * np.percentile(e, 99)
    edges = np.flatnonzero(np.diff(on.astype(np.int8))) + 1
    return [(a, b) for a, b in zip(edges, edges[1:]) if on[a] and b - a > fs * 0.005]

def decode(job):
    s, fs = job
    n = len(s)
    # carrier offset from the power spectrum
    size = 1 << (n - 1).bit_length()
    p = np.abs(np.fft.fft(s, size)) ** 2
    fr = np.fft.fftfreq(size, 1 / fs)
    p[np.abs(fr) > 140e3] = 0
    off = (fr * p).sum() / p.sum()
    s = s * np.exp(-2j * np.pi * off / fs * np.arange(n))
    # low-pass and resample to RATE in one FFT pair
    g = gcd(RATE, fs)
    up, down = RATE // g, fs // g
    N = down
    while N < n: N *= 2
    M = N // down * up
    F = np.fft.fft(s, N)
    G = np.zeros(M, complex)
    half = int(110e3 * N / fs)          # bins inside +-110 kHz
    G[:half + 1] = F[:half + 1]
    G[-half:] = F[-half:]
    y = np.fft.ifft(G)[:n * up // down]
    dph = np.angle(y[1:] * np.conj(y[:-1]))

    for width in (8, 6, 10, 12):
        m = np.convolve(dph, np.ones(width) / width, 'same') > 0
        for drift in (1.0, 1.0005, 0.9995, 1.001, 0.999):
            T = RATE / 1e5 * drift
            ph = np.arange(0, T, 1.0)
            count = np.ceil((len(m) - 1 - ph) / T).astype(int)
            if count.min() < 615: continue
            idx = (ph[:, None] + T * np.arange(count.max())).astype(int)
            c = m[np.minimum(idx, len(m) - 1)]          # all phases at once
            length = np.stack([(count + 1) // 2, count // 2], 1)
            L = length.max()
            bb = np.zeros((len(ph), 2, L), np.float32)  # phase, parity, bit
            for par in (0, 1):
                part = c[:, par::2]
                bb[:, par, :part.shape[1]] = part * 2.0 - 1
            v = np.lib.stride_tricks.sliding_window_view(bb, 32, axis=2)
            # dot product >= 30 means at most 1 of 32 preamble bits wrong
            score = v.reshape(-1, 32) @ PATS
            hits = np.argwhere(score.reshape(len(ph), 2, -1, 4) >= 30)
            # same search order as before: phase, parity, inversion, address, position
            for p_, par, i, k in sorted(hits.tolist(), key=lambda h: (h[0], h[1], h[3], h[2])):
                end = length[p_, par]
                if end < 308 or i + 304 > end: continue
                by = np.packbits(bb[p_, par, i:min(i + 304, end)] * (1 if k < 2 else -1) > 0).tobytes()
                ad, pl = ADDR[k % 2], by[4:36]
                app = pl[0] == 0xA5 and crc(pl[:30]) == (pl[30] | pl[31] << 8)
                radio = crc(ad + pl) == int.from_bytes(by[36:38], 'big')
                if app or radio: return pl, app, radio, off, list(ad)
    return None

def read_packets(path):
    x, fs = load(path)
    bursts = find_bursts(x, fs)
    print(f'{fs / 1e6:g} MSps, {len(bursts)} bursts', file=sys.stderr)
    jobs = ((x[max(0, a - 60):b + 60].copy(), fs) for a, b in bursts)
    packets = []
    with ProcessPoolExecutor(os.cpu_count()) as pool:     # one worker per CPU core
        for n, r in enumerate(pool.map(decode, jobs, chunksize=8)):
            if r: packets.append(r)
            if n % 200 == 199: print(f'{n + 1}/{len(bursts)} bursts', file=sys.stderr)
    print(f'{len(packets)} of {len(bursts)} bursts decoded')
    return packets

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

def main():
    packets = read_packets(sys.argv[1])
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

if __name__ == '__main__':
    main()
