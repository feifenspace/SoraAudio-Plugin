//! Clean-room pure-Rust implementation of QQ Music's QRC modified Triple-DES (ECB) cipher.
//!
//! Differs from standard FIPS 46-3 DES in three well-known ways:
//! 1. Each 8-byte key/data block reverses the byte order of both 32-bit halves (`swap32`).
//! 2. Two S-box entries differ from NIST FIPS 46-3: S2[1][7] = 15 (vs 14), S4[3][5] = 10 (vs 1).
//! 3. PC-2 right-half (`D`) bit indexing uses `PC2[j] - 27` (vs `- 28`) on 28-bit left-aligned `D`.
//!
//! Decryption runs 3-pass EDE3: `D(K3) -> E(K2) -> D(K1)` with keys
//! `K1 = "!@#)(*$%"`, `K2 = "123ZXC!@"`, `K3 = "!@#)(NHL"`.

const IP: [u8; 64] = [
    58, 50, 42, 34, 26, 18, 10, 2, 60, 52, 44, 36, 28, 20, 12, 4, 62, 54, 46, 38, 30, 22, 14, 6,
    64, 56, 48, 40, 32, 24, 16, 8, 57, 49, 41, 33, 25, 17, 9, 1, 59, 51, 43, 35, 27, 19, 11, 3, 61,
    53, 45, 37, 29, 21, 13, 5, 63, 55, 47, 39, 31, 23, 15, 7,
];

const FP: [u8; 64] = [
    40, 8, 48, 16, 56, 24, 64, 32, 39, 7, 47, 15, 55, 23, 63, 31, 38, 6, 46, 14, 54, 22, 62, 30,
    37, 5, 45, 13, 53, 21, 61, 29, 36, 4, 44, 12, 52, 20, 60, 28, 35, 3, 43, 11, 51, 19, 59, 27,
    34, 2, 42, 10, 50, 18, 58, 26, 33, 1, 41, 9, 49, 17, 57, 25,
];

const E_TABLE: [u8; 48] = [
    32, 1, 2, 3, 4, 5, 4, 5, 6, 7, 8, 9, 8, 9, 10, 11, 12, 13, 12, 13, 14, 15, 16, 17, 16, 17, 18,
    19, 20, 21, 20, 21, 22, 23, 24, 25, 24, 25, 26, 27, 28, 29, 28, 29, 30, 31, 32, 1,
];

const P_TABLE: [u8; 32] = [
    16, 7, 20, 21, 29, 12, 28, 17, 1, 15, 23, 26, 5, 18, 31, 10, 2, 8, 24, 14, 32, 27, 3, 9, 19,
    13, 30, 6, 22, 11, 4, 25,
];

const PC1_C: [u8; 28] = [
    56, 48, 40, 32, 24, 16, 8, 0, 57, 49, 41, 33, 25, 17, 9, 1, 58, 50, 42, 34, 26, 18, 10, 2, 59,
    51, 43, 35,
];

const PC1_D: [u8; 28] = [
    62, 54, 46, 38, 30, 22, 14, 6, 61, 53, 45, 37, 29, 21, 13, 5, 60, 52, 44, 36, 28, 20, 12, 4,
    27, 19, 11, 3,
];

const PC2: [u8; 48] = [
    13, 16, 10, 23, 0, 4, 2, 27, 14, 5, 20, 9, 22, 18, 11, 3, 25, 7, 15, 6, 26, 19, 12, 1, 40, 51,
    30, 36, 46, 54, 29, 39, 50, 44, 32, 47, 43, 48, 38, 55, 33, 52, 45, 41, 49, 35, 28, 31,
];

const SHIFTS: [u32; 16] = [1, 1, 2, 2, 2, 2, 2, 2, 1, 2, 2, 2, 2, 2, 2, 1];

const SBOX: [[[u8; 16]; 4]; 8] = [
    [
        [14, 4, 13, 1, 2, 15, 11, 8, 3, 10, 6, 12, 5, 9, 0, 7],
        [0, 15, 7, 4, 14, 2, 13, 1, 10, 6, 12, 11, 9, 5, 3, 8],
        [4, 1, 14, 8, 13, 6, 2, 11, 15, 12, 9, 7, 3, 10, 5, 0],
        [15, 12, 8, 2, 4, 9, 1, 7, 5, 11, 3, 14, 10, 0, 6, 13],
    ],
    [
        [15, 1, 8, 14, 6, 11, 3, 4, 9, 7, 2, 13, 12, 0, 5, 10],
        [3, 13, 4, 7, 15, 2, 8, 15, 12, 0, 1, 10, 6, 9, 11, 5],
        [0, 14, 7, 11, 10, 4, 13, 1, 5, 8, 12, 6, 9, 3, 2, 15],
        [13, 8, 10, 1, 3, 15, 4, 2, 11, 6, 7, 12, 0, 5, 14, 9],
    ],
    [
        [10, 0, 9, 14, 6, 3, 15, 5, 1, 13, 12, 7, 11, 4, 2, 8],
        [13, 7, 0, 9, 3, 4, 6, 10, 2, 8, 5, 14, 12, 11, 15, 1],
        [13, 6, 4, 9, 8, 15, 3, 0, 11, 1, 2, 12, 5, 10, 14, 7],
        [1, 10, 13, 0, 6, 9, 8, 7, 4, 15, 14, 3, 11, 5, 2, 12],
    ],
    [
        [7, 13, 14, 3, 0, 6, 9, 10, 1, 2, 8, 5, 11, 12, 4, 15],
        [13, 8, 11, 5, 6, 15, 0, 3, 4, 7, 2, 12, 1, 10, 14, 9],
        [10, 6, 9, 0, 12, 11, 7, 13, 15, 1, 3, 14, 5, 2, 8, 4],
        [3, 15, 0, 6, 10, 10, 13, 8, 9, 4, 5, 11, 12, 7, 2, 14],
    ],
    [
        [2, 12, 4, 1, 7, 10, 11, 6, 8, 5, 3, 15, 13, 0, 14, 9],
        [14, 11, 2, 12, 4, 7, 13, 1, 5, 0, 15, 10, 3, 9, 8, 6],
        [4, 2, 1, 11, 10, 13, 7, 8, 15, 9, 12, 5, 6, 3, 0, 14],
        [11, 8, 12, 7, 1, 14, 2, 13, 6, 15, 0, 9, 10, 4, 5, 3],
    ],
    [
        [12, 1, 10, 15, 9, 2, 6, 8, 0, 13, 3, 4, 14, 7, 5, 11],
        [10, 15, 4, 2, 7, 12, 9, 5, 6, 1, 13, 14, 0, 11, 3, 8],
        [9, 14, 15, 5, 2, 8, 12, 3, 7, 0, 4, 10, 1, 13, 11, 6],
        [4, 3, 2, 12, 9, 5, 15, 10, 11, 14, 1, 7, 6, 0, 8, 13],
    ],
    [
        [4, 11, 2, 14, 15, 0, 8, 13, 3, 12, 9, 7, 5, 10, 6, 1],
        [13, 0, 11, 7, 4, 9, 1, 10, 14, 3, 5, 12, 2, 15, 8, 6],
        [1, 4, 11, 13, 12, 3, 7, 14, 10, 15, 6, 8, 0, 5, 9, 2],
        [6, 11, 13, 8, 1, 4, 10, 7, 9, 5, 0, 15, 14, 2, 3, 12],
    ],
    [
        [13, 2, 8, 4, 6, 15, 11, 1, 10, 9, 3, 14, 5, 0, 12, 7],
        [1, 15, 13, 8, 10, 3, 7, 4, 12, 5, 6, 11, 0, 14, 9, 2],
        [7, 11, 4, 1, 9, 12, 14, 2, 0, 6, 10, 13, 15, 3, 5, 8],
        [2, 1, 14, 7, 4, 10, 8, 13, 15, 12, 9, 0, 3, 5, 6, 11],
    ],
];

fn swap32(b: [u8; 8]) -> [u8; 8] {
    [b[3], b[2], b[1], b[0], b[7], b[6], b[5], b[4]]
}

fn permute(val: u64, table: &[u8], width: u32) -> u64 {
    let mut out = 0u64;
    for &p in table {
        out = (out << 1) | ((val >> (width - u32::from(p))) & 1);
    }
    out
}

fn subkeys(key: [u8; 8]) -> [u64; 16] {
    let k = u64::from_be_bytes(swap32(key));
    let mut c = 0u32;
    for (i, &p) in PC1_C.iter().enumerate() {
        c |= (((k >> (63 - u32::from(p))) & 1) as u32) << (31 - i);
    }
    let mut d = 0u32;
    for (i, &p) in PC1_D.iter().enumerate() {
        d |= (((k >> (63 - u32::from(p))) & 1) as u32) << (31 - i);
    }
    let mut ks = [0u64; 16];
    for (round, &sh) in SHIFTS.iter().enumerate() {
        c = ((c << sh) | (c >> (28 - sh))) & 0xffff_fff0;
        d = ((d << sh) | (d >> (28 - sh))) & 0xffff_fff0;
        let mut rk = 0u64;
        for &p in &PC2[..24] {
            rk = (rk << 1) | u64::from((c >> (31 - u32::from(p))) & 1);
        }
        for &p in &PC2[24..] {
            rk = (rk << 1) | u64::from((d >> (31 - u32::from(p - 27))) & 1);
        }
        ks[round] = rk;
    }
    ks
}

fn des_block(block: [u8; 8], ks: &[u64; 16], decrypt: bool) -> [u8; 8] {
    let v = permute(u64::from_be_bytes(swap32(block)), &IP, 64);
    let mut l = (v >> 32) as u32;
    let mut r = v as u32;
    for round in 0..16 {
        let k = if decrypt { ks[15 - round] } else { ks[round] };
        let er = permute(u64::from(r), &E_TABLE, 32) ^ k;
        let mut s = 0u32;
        for i in 0..8 {
            let chunk = ((er >> (42 - 6 * i)) & 0x3f) as usize;
            let row = ((chunk & 0x20) >> 4) | (chunk & 1);
            let col = (chunk >> 1) & 0x0f;
            s = (s << 4) | u32::from(SBOX[i][row][col]);
        }
        let next_r = l ^ (permute(u64::from(s), &P_TABLE, 32) as u32);
        l = r;
        r = next_r;
    }
    let pre = (u64::from(r) << 32) | u64::from(l);
    swap32(permute(pre, &FP, 64).to_be_bytes())
}

pub fn decrypt_qrc_ecb(data: &mut [u8]) -> Result<(), String> {
    if data.len() % 8 != 0 {
        return Err("invalid block size".into());
    }
    let k1 = subkeys(*b"!@#)(*$%");
    let k2 = subkeys(*b"123ZXC!@");
    let k3 = subkeys(*b"!@#)(NHL");
    for chunk in data.chunks_exact_mut(8) {
        let block: [u8; 8] = chunk.try_into().expect("8-byte chunk");
        let b1 = des_block(block, &k3, true);
        let b2 = des_block(b1, &k2, false);
        let b3 = des_block(b2, &k1, true);
        chunk.copy_from_slice(&b3);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encrypt_decrypt_roundtrip() {
        let k1 = subkeys(*b"!@#)(*$%");
        let k2 = subkeys(*b"123ZXC!@");
        let k3 = subkeys(*b"!@#)(NHL");
        let plain = *b"\x78\x9c\x4d\x9aQRC!";
        let c1 = des_block(plain, &k1, false);
        let c2 = des_block(c1, &k2, true);
        let mut buf = des_block(c2, &k3, false);
        decrypt_qrc_ecb(&mut buf).unwrap();
        assert_eq!(buf, plain);
    }

    #[test]
    fn decrypts_live_qrc_first_block_to_zlib_header() {
        let mut blk = [0xe5, 0xd9, 0x4a, 0x70, 0xc9, 0x1f, 0x70, 0x22];
        decrypt_qrc_ecb(&mut blk).unwrap();
        assert_eq!(&blk[..2], &[0x78, 0x9c]);
    }
}
