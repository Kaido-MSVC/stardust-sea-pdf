//! 開啟加密 PDF 所需的 MD5、RC4 與 AES-128 解密，只用標準函式庫。
//!
//! 只用空密碼解開檔案，沒有需要保護的秘密，因此不防範計時攻擊，也不可用於其他用途。

/// RFC 1321 §3.4 的常數，第 i 項為 2³² × |sin(i + 1)| 的整數部分。
const SINES: [u32; 64] = [
    0xd76a_a478,
    0xe8c7_b756,
    0x2420_70db,
    0xc1bd_ceee,
    0xf57c_0faf,
    0x4787_c62a,
    0xa830_4613,
    0xfd46_9501,
    0x6980_98d8,
    0x8b44_f7af,
    0xffff_5bb1,
    0x895c_d7be,
    0x6b90_1122,
    0xfd98_7193,
    0xa679_438e,
    0x49b4_0821,
    0xf61e_2562,
    0xc040_b340,
    0x265e_5a51,
    0xe9b6_c7aa,
    0xd62f_105d,
    0x0244_1453,
    0xd8a1_e681,
    0xe7d3_fbc8,
    0x21e1_cde6,
    0xc337_07d6,
    0xf4d5_0d87,
    0x455a_14ed,
    0xa9e3_e905,
    0xfcef_a3f8,
    0x676f_02d9,
    0x8d2a_4c8a,
    0xfffa_3942,
    0x8771_f681,
    0x6d9d_6122,
    0xfde5_380c,
    0xa4be_ea44,
    0x4bde_cfa9,
    0xf6bb_4b60,
    0xbebf_bc70,
    0x289b_7ec6,
    0xeaa1_27fa,
    0xd4ef_3085,
    0x0488_1d05,
    0xd9d4_d039,
    0xe6db_99e5,
    0x1fa2_7cf8,
    0xc4ac_5665,
    0xf429_2244,
    0x432a_ff97,
    0xab94_23a7,
    0xfc93_a039,
    0x655b_59c3,
    0x8f0c_cc92,
    0xffef_f47d,
    0x8584_5dd1,
    0x6fa8_7e4f,
    0xfe2c_e6e0,
    0xa301_4314,
    0x4e08_11a1,
    0xf753_7e82,
    0xbd3a_f235,
    0x2ad7_d2bb,
    0xeb86_d391,
];
const SHIFTS: [[u32; 4]; 4] = [
    [7, 12, 17, 22],
    [5, 9, 14, 20],
    [4, 11, 16, 23],
    [6, 10, 15, 21],
];

/// RFC 1321。依序接上所有片段後計算。
pub(crate) fn md5(parts: &[&[u8]]) -> [u8; 16] {
    let mut state = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];
    let mut block = [0; 64];
    let mut filled = 0;
    let mut length = 0_u64;
    let bytes = parts.iter().copied().flatten().copied();
    for byte in bytes {
        block[filled] = byte;
        filled += 1;
        length = length.wrapping_add(8);
        if filled == block.len() {
            md5_block(&mut state, &block);
            filled = 0;
        }
    }
    block[filled] = 0x80;
    block[filled + 1..].fill(0);
    if filled >= 56 {
        md5_block(&mut state, &block);
        block.fill(0);
    }
    block[56..].copy_from_slice(&length.to_le_bytes());
    md5_block(&mut state, &block);
    let mut output = [0; 16];
    for (target, word) in output.chunks_exact_mut(4).zip(state) {
        target.copy_from_slice(&word.to_le_bytes());
    }
    output
}

fn md5_block(state: &mut [u32; 4], block: &[u8; 64]) {
    let mut words = [0; 16];
    for (word, bytes) in words.iter_mut().zip(block.chunks_exact(4)) {
        *word = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    }
    let [mut a, mut b, mut c, mut d] = *state;
    for (step, &sine) in SINES.iter().enumerate() {
        let round = step / 16;
        let (mixed, index) = match round {
            0 => ((b & c) | (!b & d), step),
            1 => ((d & b) | (!d & c), 5 * step + 1),
            2 => (b ^ c ^ d, 3 * step + 5),
            _ => (c ^ (b | !d), 7 * step),
        };
        let sum = a
            .wrapping_add(mixed)
            .wrapping_add(sine)
            .wrapping_add(words[index % 16]);
        (a, d, c) = (d, c, b);
        b = b.wrapping_add(sum.rotate_left(SHIFTS[round][step % 4]));
    }
    for (value, add) in state.iter_mut().zip([a, b, c, d]) {
        *value = value.wrapping_add(add);
    }
}

/// RC4 金鑰流。加密與解密相同，可分段處理。
pub(crate) struct Rc4 {
    state: [u8; 256],
    i: u8,
    j: u8,
}

impl Rc4 {
    /// `key` 不可為空。
    pub(crate) fn new(key: &[u8]) -> Self {
        let mut state = [0; 256];
        for (value, slot) in (0..=u8::MAX).zip(&mut state) {
            *slot = value;
        }
        let mut j = 0_u8;
        for (i, &byte) in (0..state.len()).zip(key.iter().cycle()) {
            j = j.wrapping_add(state[i]).wrapping_add(byte);
            state.swap(i, usize::from(j));
        }
        Self { state, i: 0, j: 0 }
    }

    pub(crate) fn apply(&mut self, data: &mut [u8]) {
        for byte in data {
            self.i = self.i.wrapping_add(1);
            let (i, a) = (usize::from(self.i), self.state[usize::from(self.i)]);
            self.j = self.j.wrapping_add(a);
            let j = usize::from(self.j);
            let b = self.state[j];
            self.state[i] = b;
            self.state[j] = a;
            *byte ^= self.state[usize::from(a.wrapping_add(b))];
        }
    }
}

/// GF(2⁸) 的乘 2，模 x⁸ + x⁴ + x³ + x + 1。
const fn double(value: u8) -> u8 {
    let reduced = if value & 0x80 == 0 { 0 } else { 0x1b };
    (value << 1) ^ reduced
}

/// FIPS 197 §5.1.1 的 S-box：乘法反元素再套用仿射轉換。
#[expect(
    clippy::as_conversions,
    reason = "const fn 不能使用 From，u8 轉 usize 不失真"
)]
const fn substitution() -> [u8; 256] {
    let mut table = [0; 256];
    // p 依序走訪所有非零元素（每次乘 3），q 是 p 的反元素（每次除以 3）。
    let (mut p, mut q) = (1_u8, 1_u8);
    loop {
        p ^= double(p);
        q ^= q << 1;
        q ^= q << 2;
        q ^= q << 4;
        if q & 0x80 != 0 {
            q ^= 0x09;
        }
        let spread = q ^ q.rotate_left(1) ^ q.rotate_left(2) ^ q.rotate_left(3) ^ q.rotate_left(4);
        table[p as usize] = spread ^ 0x63;
        if p == 1 {
            break;
        }
    }
    table[0] = 0x63;
    table
}

#[expect(
    clippy::as_conversions,
    reason = "const fn 不能使用 From，u8 轉 usize 不失真"
)]
#[expect(clippy::cast_possible_truncation, reason = "索引小於 256")]
const fn inverted(table: &[u8; 256]) -> [u8; 256] {
    let mut output = [0; 256];
    let mut index = 0;
    while index < 256 {
        output[table[index] as usize] = index as u8;
        index += 1;
    }
    output
}

/// 反向 S-box 之後的 `InvMixColumns`：每個輸入位元組對一欄四個位元組的貢獻，低位在前。
#[expect(
    clippy::as_conversions,
    reason = "const fn 不能使用 From，索引小於 256"
)]
#[expect(clippy::cast_possible_truncation, reason = "索引小於 256")]
const fn columns() -> [u32; 256] {
    let mut output = [0; 256];
    let mut index = 0;
    while index < 256 {
        let x = index as u8;
        let (x2, x4) = (double(x), double(double(x)));
        let x8 = double(x4);
        output[index] = u32::from_le_bytes([x8 ^ x4 ^ x2, x8 ^ x, x8 ^ x4 ^ x, x8 ^ x2 ^ x]);
        index += 1;
    }
    output
}

static FORWARD: [u8; 256] = substitution();
static INVERSE: [u8; 256] = inverted(&substitution());
static COLUMNS: [u32; 256] = columns();

/// AES-128 解密，FIPS 197 §5.3。
pub(crate) struct Aes128 {
    keys: [[u8; 16]; 11],
}

impl Aes128 {
    pub(crate) fn new(key: [u8; 16]) -> Self {
        let mut keys = [key; 11];
        let mut round = 1_u8;
        for index in 1..keys.len() {
            let previous = keys[index - 1];
            let [.., a, b, c, d] = previous;
            let mut word = [b, c, d, a].map(|byte| FORWARD[usize::from(byte)]);
            word[0] ^= round;
            round = double(round);
            for (target, source) in keys[index]
                .chunks_exact_mut(4)
                .zip(previous.chunks_exact(4))
            {
                for (value, byte) in word.iter_mut().zip(source) {
                    *value ^= byte;
                }
                target.copy_from_slice(&word);
            }
        }
        Self { keys }
    }

    pub(crate) fn decrypt_block(&self, input: [u8; 16]) -> [u8; 16] {
        let [first, middle @ .., last] = &self.keys;
        let mut state = xor(input, last);
        for key in middle.iter().rev() {
            state = xor(unshift(&state), key);
            for column in state.chunks_exact_mut(4) {
                let mixed = (0_u32..)
                    .step_by(8)
                    .zip(&*column)
                    .fold(0, |mixed, (turn, &byte)| {
                        mixed ^ COLUMNS[usize::from(byte)].rotate_left(turn)
                    });
                column.copy_from_slice(&mixed.to_le_bytes());
            }
        }
        xor(unshift(&state), first)
    }

    /// CBC 模式就地解密。`previous` 是前一個密文區塊，處理後更新，可分段呼叫。
    /// `data` 不足一個區塊的尾端不處理。
    pub(crate) fn decrypt_cbc(&self, previous: &mut [u8; 16], data: &mut [u8]) {
        for block in data.chunks_exact_mut(16) {
            let mut cipher = [0; 16];
            cipher.copy_from_slice(block);
            block.copy_from_slice(&xor(self.decrypt_block(cipher), previous));
            *previous = cipher;
        }
    }
}

fn xor(mut state: [u8; 16], key: &[u8; 16]) -> [u8; 16] {
    for (value, byte) in state.iter_mut().zip(key) {
        *value ^= byte;
    }
    state
}

/// `InvShiftRows` 與 `InvSubBytes`。第 r 列向右移 r 格。
fn unshift(state: &[u8; 16]) -> [u8; 16] {
    std::array::from_fn(|at| {
        let row = at % 4;
        INVERSE[usize::from(state[(at + 16 - 4 * row) % 16])]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(text: &str) -> Vec<u8> {
        let digits: Vec<_> = text
            .bytes()
            .filter(|byte| !byte.is_ascii_whitespace())
            .collect();
        digits
            .chunks_exact(2)
            .map(|pair| {
                let pair = std::str::from_utf8(pair).expect("十六進位");
                u8::from_str_radix(pair, 16).expect("十六進位")
            })
            .collect()
    }

    fn block(text: &str) -> [u8; 16] {
        hex(text).try_into().expect("16 位元組")
    }

    /// RFC 1321 附錄 A.5 的全部測試值。
    #[test]
    fn md5_matches_rfc_1321() {
        for (text, digest) in [
            ("", "d41d8cd98f00b204e9800998ecf8427e"),
            ("a", "0cc175b9c0f1b6a831c399e269772661"),
            ("abc", "900150983cd24fb0d6963f7d28e17f72"),
            ("message digest", "f96b697d7cb7938d525a2f31aaf161d0"),
            (
                "abcdefghijklmnopqrstuvwxyz",
                "c3fcd3d76192e4007dfb496cca67e13b",
            ),
            (
                "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789",
                "d174ab98d277d9f5a5611c2c9f419d9f",
            ),
            (
                "12345678901234567890123456789012345678901234567890123456789012345678901234567890",
                "57edf4a22be3c955ac49da2e2107b67a",
            ),
        ] {
            assert_eq!(md5(&[text.as_bytes()]), block(digest), "{text}");
            let (head, tail) = text.as_bytes().split_at(text.len() / 2);
            assert_eq!(md5(&[head, b"", tail]), block(digest), "{text}");
        }
    }

    /// RFC 6229 的 40、56、64、80 與 128 位元金鑰，位移 0 與 16 的金鑰流。
    #[test]
    fn rc4_matches_rfc_6229() {
        for (key, stream) in [
            (
                "0102030405",
                "b2396305f03dc027ccc3524a0a1118a8 6982944f18fc82d589c403a47a0d0919",
            ),
            (
                "01020304050607",
                "293f02d47f37c9b633f2af5285feb46b e620f1390d19bd84e2e0fd752031afc1",
            ),
            (
                "0102030405060708",
                "97ab8a1bf0afb96132f2f67258da15a8 8263efdb45c4a18684ef87e6b19e5b09",
            ),
            (
                "0102030405060708090a",
                "ede3b04643e586cc907dc21851709902 03516ba78f413beb223aa5d4d2df6711",
            ),
            (
                "0102030405060708090a0b0c0d0e0f10",
                "9ac7cc9a609d1ef7b2932899cde41b97 5248c4959014126a6e8a84f11d1a9e1c",
            ),
        ] {
            let mut data = [0; 32];
            let mut cipher = Rc4::new(&hex(key));
            let (head, tail) = data.split_at_mut(7);
            cipher.apply(head);
            cipher.apply(tail);
            assert_eq!(data.as_slice(), hex(stream), "{key}");
        }
    }

    /// FIPS 197 附錄 C.1，以及附錄 B 的範例。
    #[test]
    fn aes_matches_fips_197() {
        for (key, plain, cipher) in [
            (
                "000102030405060708090a0b0c0d0e0f",
                "00112233445566778899aabbccddeeff",
                "69c4e0d86a7b0430d8cdb78070b4c55a",
            ),
            (
                "2b7e151628aed2a6abf7158809cf4f3c",
                "3243f6a8885a308d313198a2e0370734",
                "3925841d02dc09fbdc118597196a0b32",
            ),
        ] {
            assert_eq!(
                Aes128::new(block(key)).decrypt_block(block(cipher)),
                block(plain)
            );
        }
    }

    /// NIST SP 800-38A F.2.2 CBC-AES128.Decrypt。
    #[test]
    fn aes_cbc_matches_sp_800_38a() {
        let mut data = hex(
            "7649abac8119b246cee98e9b12e9197d 5086cb9b507219ee95db113a917678b2
             73bed6b8e3c1743b7116e69e22229516 3ff1caa1681fac09120eca307586e1a7",
        );
        let cipher = Aes128::new(block("2b7e151628aed2a6abf7158809cf4f3c"));
        let mut previous = block("000102030405060708090a0b0c0d0e0f");
        let (head, tail) = data.split_at_mut(16);
        cipher.decrypt_cbc(&mut previous, head);
        cipher.decrypt_cbc(&mut previous, tail);
        let plain = hex(
            "6bc1bee22e409f96e93d7e117393172a ae2d8a571e03ac9c9eb76fac45af8e51
             30c81c46a35ce411e5fbc1191a0a52ef f69f2445df4f9b17ad2b417be66c3710",
        );
        assert_eq!(data, plain);
    }
}
