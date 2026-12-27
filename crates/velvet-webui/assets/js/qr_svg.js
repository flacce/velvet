// Pure zero-dependency QR Code SVG generator (Byte mode, EC Level L, Versions 1-10)
const GF_EXP = new Uint8Array(512);
const GF_LOG = new Uint8Array(256);
for (let i = 0, x = 1; i < 255; i++) {
  GF_EXP[i] = x;
  GF_LOG[x] = i;
  x <<= 1;
  if (x & 0x100) x ^= 0x11d;
}
for (let i = 255; i < 512; i++) GF_EXP[i] = GF_EXP[i - 255];

const gfMul = (a, b) => (a && b ? GF_EXP[GF_LOG[a] + GF_LOG[b]] : 0);

// [ecPerBlock, [[blockCount, dataPerBlock], ...], alignCenters]
const VERSIONS = [
  null,
  [7, [[1, 19]], []],
  [10, [[1, 34]], [6, 18]],
  [15, [[1, 55]], [6, 22]],
  [20, [[1, 80]], [6, 26]],
  [26, [[1, 108]], [6, 30]],
  [18, [[2, 68]], [6, 34]],
  [20, [[2, 78]], [6, 22, 38]],
  [24, [[2, 97]], [6, 24, 42]],
  [30, [[2, 116]], [6, 26, 46]],
  [18, [[2, 68], [2, 69]], [6, 28, 50]],
];

function rsGenPoly(deg) {
  let poly = [1];
  for (let i = 0; i < deg; i++) {
    const next = new Array(poly.length + 1).fill(0);
    const root = GF_EXP[i];
    for (let j = 0; j < poly.length; j++) {
      next[j] ^= poly[j];
      next[j + 1] ^= gfMul(poly[j], root);
    }
    poly = next;
  }
  return poly;
}

function rsEncode(data, ecLen) {
  const gen = rsGenPoly(ecLen);
  const res = new Uint8Array(data.length + ecLen);
  res.set(data);
  for (let i = 0; i < data.length; i++) {
    const coef = res[i];
    if (coef !== 0) {
      for (let j = 0; j < gen.length; j++) res[i + j] ^= gfMul(gen[j], coef);
    }
  }
  return res.slice(data.length);
}

function bchBits(data, poly, dataBits, totalBits) {
  let d = data << (totalBits - dataBits);
  const polyDeg = totalBits - dataBits;
  for (let i = dataBits - 1; i >= 0; i--) {
    if (d & (1 << (i + polyDeg))) d ^= poly << i;
  }
  return (data << polyDeg) | d;
}

function encodeData(bytes) {
  let ver = 1;
  while (ver <= 10) {
    const cap = VERSIONS[ver][1].reduce((s, [c, k]) => s + c * k, 0);
    const hdrBytes = ver < 10 ? 2 : 3;
    if (bytes.length + hdrBytes <= cap) break;
    ver++;
  }
  if (ver > 10) throw new Error('QR payload exceeds version 10 capacity');
  const [ecLen, groups, aligns] = VERSIONS[ver];
  const totalData = groups.reduce((s, [c, k]) => s + c * k, 0);
  const bits = [];
  const push = (v, n) => { for (let i = n - 1; i >= 0; i--) bits.push((v >>> i) & 1); };
  push(0b0100, 4); // byte mode
  push(bytes.length, ver < 10 ? 8 : 16);
  for (const b of bytes) push(b, 8);
  const rem = totalData * 8 - bits.length;
  push(0, Math.min(4, Math.max(0, rem)));
  while (bits.length % 8) bits.push(0);
  const cw = new Uint8Array(totalData);
  for (let i = 0; i < bits.length / 8; i++) {
    let v = 0;
    for (let j = 0; j < 8; j++) v = (v << 1) | bits[i * 8 + j];
    cw[i] = v;
  }
  for (let i = bits.length / 8, p = 0; i < totalData; i++, p++) cw[i] = p & 1 ? 0x11 : 0xec;

  const dataBlocks = [], ecBlocks = [];
  let off = 0;
  for (const [count, len] of groups) {
    for (let i = 0; i < count; i++) {
      const blk = cw.slice(off, off + len);
      off += len;
      dataBlocks.push(blk);
      ecBlocks.push(rsEncode(blk, ecLen));
    }
  }
  const out = [];
  const maxD = Math.max(...dataBlocks.map((b) => b.length));
  for (let i = 0; i < maxD; i++) for (const b of dataBlocks) if (i < b.length) out.push(b[i]);
  for (let i = 0; i < ecLen; i++) for (const b of ecBlocks) out.push(b[i]);
  return { ver, aligns, codewords: out };
}

function buildMatrix(ver, aligns, codewords) {
  const n = ver * 4 + 17;
  const mat = Array.from({ length: n }, () => new Int8Array(n).fill(-1));
  const func = Array.from({ length: n }, () => new Uint8Array(n));
  const set = (r, c, v, f = 1) => { if (r >= 0 && r < n && c >= 0 && c < n) { mat[r][c] = v; func[r][c] = f; } };
  const finder = (r0, c0) => {
    for (let r = -1; r <= 7; r++) for (let c = -1; c <= 7; c++) {
      const on = r >= 0 && r <= 6 && c >= 0 && c <= 6 && (r === 0 || r === 6 || c === 0 || c === 6 || (r >= 2 && r <= 4 && c >= 2 && c <= 4));
      set(r0 + r, c0 + c, on ? 1 : 0);
    }
  };
  finder(0, 0); finder(0, n - 7); finder(n - 7, 0);
  for (let i = 8; i < n - 8; i++) { set(6, i, i % 2 === 0 ? 1 : 0); set(i, 6, i % 2 === 0 ? 1 : 0); }
  for (const ar of aligns) for (const ac of aligns) {
    if (func[ar][ac]) continue;
    for (let r = -2; r <= 2; r++) for (let c = -2; c <= 2; c++) {
      set(ar + r, ac + c, Math.max(Math.abs(r), Math.abs(c)) === 1 ? 0 : 1);
    }
  }
  set(4 * ver + 9, 8, 1);
  for (let i = 0; i < 9; i++) { if (i !== 6) { set(8, i, 0); set(i, 8, 0); } }
  for (let i = 0; i < 8; i++) { set(8, n - 1 - i, 0); set(n - 1 - i, 8, 0); }
  if (ver >= 7) {
    const vb = bchBits(ver, 0x1f25, 6, 18);
    for (let i = 0; i < 18; i++) {
      const bit = (vb >>> i) & 1;
      set(Math.floor(i / 3), n - 11 + (i % 3), bit);
      set(n - 11 + (i % 3), Math.floor(i / 3), bit);
    }
  }
  const dataBits = [];
  for (const b of codewords) for (let i = 7; i >= 0; i--) dataBits.push((b >>> i) & 1);
  let bi = 0, up = true;
  for (let col = n - 1; col >= 1; col -= 2) {
    if (col === 6) col--;
    for (let i = 0; i < n; i++) {
      const r = up ? n - 1 - i : i;
      for (const c of [col, col - 1]) if (!func[r][c]) mat[r][c] = bi < dataBits.length ? dataBits[bi++] : 0;
    }
    up = !up;
  }
  const masks = [
    (r, c) => (r + c) % 2 === 0,
    (r) => r % 2 === 0,
    (_, c) => c % 3 === 0,
    (r, c) => (r + c) % 3 === 0,
    (r, c) => (Math.floor(r / 2) + Math.floor(c / 3)) % 2 === 0,
    (r, c) => ((r * c) % 2) + ((r * c) % 3) === 0,
    (r, c) => (((r * c) % 2) + ((r * c) % 3)) % 2 === 0,
    (r, c) => (((r + c) % 2) + ((r * c) % 3)) % 2 === 0,
  ];
  const applyFmt = (m, maskId) => {
    const fb = bchBits((0b01 << 3) | maskId, 0x537, 5, 15) ^ 0x5412;
    const bit = (i) => (fb >>> i) & 1;
    for (let i = 0; i < 6; i++) m[8][i] = bit(14 - i);
    m[8][7] = bit(8); m[8][8] = bit(7); m[7][8] = bit(6);
    for (let i = 0; i < 6; i++) m[5 - i][8] = bit(5 - i);
    for (let i = 0; i < 8; i++) m[8][n - 1 - i] = bit(i);
    for (let i = 0; i < 7; i++) m[n - 1 - i][8] = bit(14 - i);
  };
  let best = null, bestScore = Infinity;
  for (let id = 0; id < 8; id++) {
    const cand = mat.map((row, r) => row.map((v, c) => (func[r][c] ? v : v ^ (masks[id](r, c) ? 1 : 0))));
    applyFmt(cand, id);
    let score = 0;
    for (let r = 0; r < n; r++) for (let c = 0; c < n; c++) {
      if (c > 0 && cand[r][c] === cand[r][c - 1]) score++;
      if (r > 0 && cand[r][c] === cand[r - 1][c]) score++;
    }
    if (score < bestScore) { bestScore = score; best = cand; }
  }
  return best;
}

export function renderQrSvg(text, { margin = 4, size = 168 } = {}) {
  const bytes = new TextEncoder().encode(String(text));
  const { ver, aligns, codewords } = encodeData(bytes);
  const mat = buildMatrix(ver, aligns, codewords);
  const n = mat.length;
  const total = n + margin * 2;
  let d = '';
  for (let r = 0; r < n; r++) {
    for (let c = 0; c < n; c++) {
      if (mat[r][c]) d += `M${c + margin},${r + margin}h1v1h-1z`;
    }
  }
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${total} ${total}" width="${size}" height="${size}" role="img" aria-label="QR Code"><rect width="${total}" height="${total}" fill="#fff"/><path d="${d}" fill="#000"/></svg>`;
}
