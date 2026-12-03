"""The parity shards of a recovery set (recovery.bs, "Parity shards"), as the specification gives
them: the Lagrange form of each group's polynomial over GF(2^16), symbols in its Cantor basis.

    python rs.py    (a self-test)

Slow, but enough for the cases' few shards of 4 KiB.
"""

POLY = 0x1002D  # x^16 + x^5 + x^3 + x^2 + 1
BETA = [0x0001, 0xACCA, 0x3C0E, 0x163E, 0xC582, 0xED2E, 0x914C, 0x4012,
        0x6C98, 0x10D8, 0x6A72, 0xB900, 0xFDB8, 0xFB34, 0xFF38, 0x991E]

_tables = None


def tables():
    """exp and log of the field (x a generator), and the element of each symbol and its inverse."""
    global _tables
    if _tables is None:
        exp, log = [0] * 131070, [0] * 65536
        v = 1
        for k in range(65535):
            exp[k] = exp[k + 65535] = v
            log[v] = k
            v <<= 1
            if v & 0x10000:
                v ^= POLY
        if len(set(exp[:65535])) != 65535:
            raise AssertionError("x is not a generator of the field")
        elem = [0] * 65536
        for s in range(1, 65536):
            low = s & -s
            elem[s] = elem[s ^ low] ^ BETA[low.bit_length() - 1]
        sym = [0] * 65536
        for s, e in enumerate(elem):
            sym[e] = s
        _tables = exp, log, elem, sym
    return _tables


def mul(a, b):
    exp, log, _, _ = tables()
    return 0 if a == 0 or b == 0 else exp[log[a] + log[b]]


def div(a, b):
    exp, log, _, _ = tables()
    return 0 if a == 0 else exp[(log[a] - log[b]) % 65535]


def symbols(shard):
    """The symbols of a shard (R40): of every 64 bytes, 32 least significant bytes, then 32 most."""
    out = []
    for at in range(0, len(shard), 64):
        out.extend(shard[at + c] | shard[at + 32 + c] << 8 for c in range(32))
    return out


def shard_of(syms):
    out = bytearray(2 * len(syms))
    for c, v in enumerate(syms):
        at = 64 * (c // 32) + c % 32
        out[at], out[at + 32] = v & 0xFF, v >> 8
    return bytes(out)


def parity(data, p, only=None):
    """The parity shards P_0, ..., P_{p-1} of data shards `data` (each of the slice size), or
    [P_only] alone: the shards of each group of m (the power of two from p on) at the points
    ω_{(g+1)m+r}, and the symbol c of P_j the sum over the groups of their polynomial at ω_j (R42)."""
    _, _, elem, sym = tables()
    m = 1
    while m < p:
        m *= 2
    size = len(data[0]) // 2
    out = []
    for j in range(p) if only is None else [only]:
        acc = [0] * size
        for i, d in enumerate(data):
            g, r = divmod(i, m)
            at = elem[(g + 1) * m + r]
            coef = 1
            for k in range((g + 1) * m, (g + 2) * m):
                if k != (g + 1) * m + r:
                    coef = mul(coef, div(elem[j] ^ elem[k], at ^ elem[k]))
            if coef:
                for c, s in enumerate(symbols(d)):
                    if s:
                        acc[c] ^= mul(coef, elem[s])
        out.append(shard_of([sym[e] for e in acc]))
    return out


if __name__ == "__main__":
    _, _, elem, _ = tables()
    for b in range(1, 16):  # the basis is the Cantor basis the note says
        assert mul(elem[1 << b], elem[1 << b]) ^ elem[1 << b] == elem[1 << (b - 1)]
    # a single data shard and a single parity shard: m = 1, f constant, P_0 = d_0
    d = bytes(range(256)) * 16
    assert parity([d], 1) == [d]
    print("ok")
