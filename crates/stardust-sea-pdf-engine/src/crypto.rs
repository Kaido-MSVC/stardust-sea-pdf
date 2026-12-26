//! 開啟加密 PDF 所需的 MD5、SHA-2、RC4 與 AES，只用標準函式庫。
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

/// FIPS 180-4 §4.2.3：前 80 個質數立方根小數部分的前 64 位元。前 64 項的高半部即 SHA-256 的常數。
const CUBE_ROOTS: [u64; 80] = [
    0x428a_2f98_d728_ae22,
    0x7137_4491_23ef_65cd,
    0xb5c0_fbcf_ec4d_3b2f,
    0xe9b5_dba5_8189_dbbc,
    0x3956_c25b_f348_b538,
    0x59f1_11f1_b605_d019,
    0x923f_82a4_af19_4f9b,
    0xab1c_5ed5_da6d_8118,
    0xd807_aa98_a303_0242,
    0x1283_5b01_4570_6fbe,
    0x2431_85be_4ee4_b28c,
    0x550c_7dc3_d5ff_b4e2,
    0x72be_5d74_f27b_896f,
    0x80de_b1fe_3b16_96b1,
    0x9bdc_06a7_25c7_1235,
    0xc19b_f174_cf69_2694,
    0xe49b_69c1_9ef1_4ad2,
    0xefbe_4786_384f_25e3,
    0x0fc1_9dc6_8b8c_d5b5,
    0x240c_a1cc_77ac_9c65,
    0x2de9_2c6f_592b_0275,
    0x4a74_84aa_6ea6_e483,
    0x5cb0_a9dc_bd41_fbd4,
    0x76f9_88da_8311_53b5,
    0x983e_5152_ee66_dfab,
    0xa831_c66d_2db4_3210,
    0xb003_27c8_98fb_213f,
    0xbf59_7fc7_beef_0ee4,
    0xc6e0_0bf3_3da8_8fc2,
    0xd5a7_9147_930a_a725,
    0x06ca_6351_e003_826f,
    0x1429_2967_0a0e_6e70,
    0x27b7_0a85_46d2_2ffc,
    0x2e1b_2138_5c26_c926,
    0x4d2c_6dfc_5ac4_2aed,
    0x5338_0d13_9d95_b3df,
    0x650a_7354_8baf_63de,
    0x766a_0abb_3c77_b2a8,
    0x81c2_c92e_47ed_aee6,
    0x9272_2c85_1482_353b,
    0xa2bf_e8a1_4cf1_0364,
    0xa81a_664b_bc42_3001,
    0xc24b_8b70_d0f8_9791,
    0xc76c_51a3_0654_be30,
    0xd192_e819_d6ef_5218,
    0xd699_0624_5565_a910,
    0xf40e_3585_5771_202a,
    0x106a_a070_32bb_d1b8,
    0x19a4_c116_b8d2_d0c8,
    0x1e37_6c08_5141_ab53,
    0x2748_774c_df8e_eb99,
    0x34b0_bcb5_e19b_48a8,
    0x391c_0cb3_c5c9_5a63,
    0x4ed8_aa4a_e341_8acb,
    0x5b9c_ca4f_7763_e373,
    0x682e_6ff3_d6b2_b8a3,
    0x748f_82ee_5def_b2fc,
    0x78a5_636f_4317_2f60,
    0x84c8_7814_a1f0_ab72,
    0x8cc7_0208_1a64_39ec,
    0x90be_fffa_2363_1e28,
    0xa450_6ceb_de82_bde9,
    0xbef9_a3f7_b2c6_7915,
    0xc671_78f2_e372_532b,
    0xca27_3ece_ea26_619c,
    0xd186_b8c7_21c0_c207,
    0xeada_7dd6_cde0_eb1e,
    0xf57d_4f7f_ee6e_d178,
    0x06f0_67aa_7217_6fba,
    0x0a63_7dc5_a2c8_98a6,
    0x113f_9804_bef9_0dae,
    0x1b71_0b35_131c_471b,
    0x28db_77f5_2304_7d84,
    0x32ca_ab7b_40c7_2493,
    0x3c9e_be0a_15c9_bebc,
    0x431d_67c4_9c10_0d4c,
    0x4cc5_d4be_cb3e_42b6,
    0x597f_299c_fc65_7e2a,
    0x5fcb_6fab_3ad6_faec,
    0x6c44_198c_4a47_5817,
];
/// 前 8 個質數平方根小數部分的前 64 位元，是 SHA-512 的初值，高半部是 SHA-256 的初值。
const SQUARE_ROOTS: [u64; 8] = [
    0x6a09_e667_f3bc_c908,
    0xbb67_ae85_84ca_a73b,
    0x3c6e_f372_fe94_f82b,
    0xa54f_f53a_5f1d_36f1,
    0x510e_527f_ade6_82d1,
    0x9b05_688c_2b3e_6c1f,
    0x1f83_d9ab_fb41_bd6b,
    0x5be0_cd19_137e_2179,
];
/// 第 9 至 16 個質數平方根小數部分的前 64 位元，是 SHA-384 的初值。
const LATER_ROOTS: [u64; 8] = [
    0xcbbb_9d5d_c105_9ed8,
    0x629a_292a_367c_d507,
    0x9159_015a_3070_dd17,
    0x152f_ecd8_f70e_5939,
    0x6733_2667_ffc0_0b31,
    0x8eb4_4a87_6858_1511,
    0xdb0c_2e0d_64f9_8fa7,
    0x47b5_481d_befa_4fa4,
];

/// SHA-256，FIPS 180-4 §6.2。依序接上所有片段後計算。
pub(crate) fn sha256(parts: &[&[u8]]) -> [u8; 32] {
    let mut state = SQUARE_ROOTS.map(high);
    padded::<64>(parts, 8, |block| sha256_block(&mut state, block));
    joined(state.iter().flat_map(|word| word.to_be_bytes()))
}

/// SHA-384，FIPS 180-4 §6.5。
pub(crate) fn sha384(parts: &[&[u8]]) -> [u8; 48] {
    let state = sha512_state(LATER_ROOTS, parts);
    joined(state.iter().flat_map(|word| word.to_be_bytes()))
}

/// SHA-512，FIPS 180-4 §6.4。
pub(crate) fn sha512(parts: &[&[u8]]) -> [u8; 64] {
    let state = sha512_state(SQUARE_ROOTS, parts);
    joined(state.iter().flat_map(|word| word.to_be_bytes()))
}

/// 只取前 `N` 個位元組。
fn joined<const N: usize>(mut bytes: impl Iterator<Item = u8>) -> [u8; N] {
    std::array::from_fn(|_| bytes.next().unwrap_or(0))
}

/// 高 32 位元。
fn high(word: u64) -> u32 {
    let [a, b, c, d, ..] = word.to_be_bytes();
    u32::from_be_bytes([a, b, c, d])
}

/// FIPS 180-4 §5.1：補上一個 1、若干 0 與總位元數，再逐區塊處理。
/// `tail` 是總位元數欄位的位元組數。
fn padded<const N: usize>(parts: &[&[u8]], tail: usize, mut each: impl FnMut(&[u8; N])) {
    let mut block = [0; N];
    let mut filled = 0;
    let mut length = 0_u64;
    for mut part in parts.iter().copied() {
        while !part.is_empty() {
            let (head, rest) = part.split_at(part.len().min(N - filled));
            block[filled..filled + head.len()].copy_from_slice(head);
            filled += head.len();
            length = length.wrapping_add(u64::try_from(head.len()).unwrap_or(0) * 8);
            part = rest;
            if filled == N {
                each(&block);
                filled = 0;
            }
        }
    }
    block[filled] = 0x80;
    block[filled + 1..].fill(0);
    if filled >= N - tail {
        each(&block);
        block.fill(0);
    }
    block[N - 8..].copy_from_slice(&length.to_be_bytes());
    each(&block);
}

fn sha256_block(state: &mut [u32; 8], block: &[u8; 64]) {
    let mut words = [0_u32; 64];
    for (word, bytes) in words.iter_mut().zip(block.chunks_exact(4)) {
        *word = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    }
    for at in 16..words.len() {
        let (a, b) = (words[at - 15], words[at - 2]);
        words[at] = words[at - 16]
            .wrapping_add(a.rotate_right(7) ^ a.rotate_right(18) ^ (a >> 3))
            .wrapping_add(words[at - 7])
            .wrapping_add(b.rotate_right(17) ^ b.rotate_right(19) ^ (b >> 10));
    }
    let mut v = *state;
    for (&word, &root) in words.iter().zip(&CUBE_ROOTS) {
        let first = v[7]
            .wrapping_add(v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25))
            .wrapping_add((v[4] & v[5]) ^ (!v[4] & v[6]))
            .wrapping_add(high(root))
            .wrapping_add(word);
        let second = (v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22))
            .wrapping_add((v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]));
        v.copy_within(..7, 1);
        v[4] = v[4].wrapping_add(first);
        v[0] = first.wrapping_add(second);
    }
    for (value, add) in state.iter_mut().zip(v) {
        *value = value.wrapping_add(add);
    }
}

fn sha512_state(mut state: [u64; 8], parts: &[&[u8]]) -> [u64; 8] {
    padded::<128>(parts, 16, |block| sha512_block(&mut state, block));
    state
}

fn sha512_block(state: &mut [u64; 8], block: &[u8; 128]) {
    let mut words = [0_u64; 80];
    for (word, bytes) in words.iter_mut().zip(block.chunks_exact(8)) {
        *word = u64::from_be_bytes(joined(bytes.iter().copied()));
    }
    for at in 16..words.len() {
        let (a, b) = (words[at - 15], words[at - 2]);
        words[at] = words[at - 16]
            .wrapping_add(a.rotate_right(1) ^ a.rotate_right(8) ^ (a >> 7))
            .wrapping_add(words[at - 7])
            .wrapping_add(b.rotate_right(19) ^ b.rotate_right(61) ^ (b >> 6));
    }
    let mut v = *state;
    for (&word, &root) in words.iter().zip(&CUBE_ROOTS) {
        let first = v[7]
            .wrapping_add(v[4].rotate_right(14) ^ v[4].rotate_right(18) ^ v[4].rotate_right(41))
            .wrapping_add((v[4] & v[5]) ^ (!v[4] & v[6]))
            .wrapping_add(root)
            .wrapping_add(word);
        let second = (v[0].rotate_right(28) ^ v[0].rotate_right(34) ^ v[0].rotate_right(39))
            .wrapping_add((v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]));
        v.copy_within(..7, 1);
        v[4] = v[4].wrapping_add(first);
        v[0] = first.wrapping_add(second);
    }
    for (value, add) in state.iter_mut().zip(v) {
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

/// AES-128 與 AES-256，FIPS 197。
pub(crate) struct Aes {
    keys: [[u8; 16]; 15],
    /// 使用的回合金鑰數：11 或 15。
    count: usize,
}

impl Aes {
    pub(crate) fn aes128(key: &[u8; 16]) -> Self {
        Self::expand(key, 11)
    }

    pub(crate) fn aes256(key: &[u8; 32]) -> Self {
        Self::expand(key, 15)
    }

    /// FIPS 197 §5.2 的金鑰展開。
    fn expand(key: &[u8], count: usize) -> Self {
        let size = key.len() / 4;
        let mut words = [[0; 4]; 60];
        for (word, bytes) in words.iter_mut().zip(key.chunks_exact(4)) {
            word.copy_from_slice(bytes);
        }
        let mut round = 1_u8;
        for at in size..4 * count {
            let [a, b, c, d] = words[at - 1];
            let mut word = if at % size == 0 {
                let mut word = [b, c, d, a].map(|byte| FORWARD[usize::from(byte)]);
                word[0] ^= round;
                round = double(round);
                word
            } else if size > 6 && at % size == 4 {
                [a, b, c, d].map(|byte| FORWARD[usize::from(byte)])
            } else {
                [a, b, c, d]
            };
            for (value, byte) in word.iter_mut().zip(words[at - size]) {
                *value ^= byte;
            }
            words[at] = word;
        }
        let keys = std::array::from_fn(|round| {
            std::array::from_fn(|byte| words[4 * round + byte / 4][byte % 4])
        });
        Self { keys, count }
    }

    fn encrypt_block(&self, input: [u8; 16]) -> [u8; 16] {
        let [first, middle @ .., last] = &self.keys[..self.count] else {
            return input;
        };
        let mut state = xor(input, first);
        for key in middle {
            state = shift(&state);
            for column in state.chunks_exact_mut(4) {
                let all = column.iter().fold(0, |all, byte| all ^ byte);
                let start = column[0];
                for row in 0..4 {
                    let next = if row == 3 { start } else { column[row + 1] };
                    column[row] ^= all ^ double(column[row] ^ next);
                }
            }
            state = xor(state, key);
        }
        xor(shift(&state), last)
    }

    /// CBC 模式就地加密。`data` 不足一個區塊的尾端不處理。
    pub(crate) fn encrypt_cbc(&self, mut previous: [u8; 16], data: &mut [u8]) {
        for block in data.chunks_exact_mut(16) {
            let mut plain = [0; 16];
            plain.copy_from_slice(block);
            previous = self.encrypt_block(xor(plain, &previous));
            block.copy_from_slice(&previous);
        }
    }

    pub(crate) fn decrypt_block(&self, input: [u8; 16]) -> [u8; 16] {
        let [first, middle @ .., last] = &self.keys[..self.count] else {
            return input;
        };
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

/// `SubBytes` 與 `ShiftRows`。第 r 列向左移 r 格。
fn shift(state: &[u8; 16]) -> [u8; 16] {
    std::array::from_fn(|at| FORWARD[usize::from(state[(at + 4 * (at % 4)) % 16])])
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
                Aes::aes128(&block(key)).decrypt_block(block(cipher)),
                block(plain)
            );
            assert_eq!(
                Aes::aes128(&block(key)).encrypt_block(block(plain)),
                block(cipher)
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
        let cipher = Aes::aes128(&block("2b7e151628aed2a6abf7158809cf4f3c"));
        let mut previous = block("000102030405060708090a0b0c0d0e0f");
        let (head, tail) = data.split_at_mut(16);
        cipher.decrypt_cbc(&mut previous, head);
        cipher.decrypt_cbc(&mut previous, tail);
        let plain = hex(
            "6bc1bee22e409f96e93d7e117393172a ae2d8a571e03ac9c9eb76fac45af8e51
             30c81c46a35ce411e5fbc1191a0a52ef f69f2445df4f9b17ad2b417be66c3710",
        );
        assert_eq!(data, plain);
        // F.2.1 CBC-AES128.Encrypt。
        let sealed = hex(
            "7649abac8119b246cee98e9b12e9197d 5086cb9b507219ee95db113a917678b2
             73bed6b8e3c1743b7116e69e22229516 3ff1caa1681fac09120eca307586e1a7",
        );
        cipher.encrypt_cbc(block("000102030405060708090a0b0c0d0e0f"), &mut data);
        assert_eq!(data, sealed);
    }

    /// FIPS 197 附錄 C.3，以及 NIST SP 800-38A F.2.6 CBC-AES256.Decrypt。
    #[test]
    fn aes_256_matches_the_standards() {
        let key = |text| <[u8; 32]>::try_from(hex(text)).expect("32 位元組");
        let cipher = Aes::aes256(&key(
            "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f",
        ));
        let plain = block("00112233445566778899aabbccddeeff");
        let sealed = block("8ea2b7ca516745bfeafc49904b496089");
        assert_eq!(cipher.decrypt_block(sealed), plain);
        assert_eq!(cipher.encrypt_block(plain), sealed);

        let mut data = hex(
            "f58c4c04d6e5f1ba779eabfb5f7bfbd6 9cfc4e967edb808d679f777bc6702c7d
             39f23369a9d9bacfa530e26304231461 b2eb05e2c39be9fcda6c19078c6a9d1b",
        );
        let cipher = Aes::aes256(&key(
            "603deb1015ca71be2b73aef0857d77811f352c073b6108d72d9810a30914dff4",
        ));
        cipher.decrypt_cbc(&mut block("000102030405060708090a0b0c0d0e0f"), &mut data);
        let plain = hex(
            "6bc1bee22e409f96e93d7e117393172a ae2d8a571e03ac9c9eb76fac45af8e51
             30c81c46a35ce411e5fbc1191a0a52ef f69f2445df4f9b17ad2b417be66c3710",
        );
        assert_eq!(data, plain);
    }

    /// FIPS 180-4 的公開範例（NIST CSRC）：空字串、一個區塊、兩個區塊與一百萬個 a。
    #[test]
    fn sha_2_matches_fips_180_4() {
        let long = "a".repeat(1_000_000);
        for (text, short, middle, full) in [
            (
                "abc",
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
                "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed
                 8086072ba1e7cc2358baeca134c825a7",
                "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a
                 2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
            ),
            (
                "",
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
                "38b060a751ac96384cd9327eb1b1e36a21fdb71114be07434c0cc7bf63f6e1da
                 274edebfe76f65fbd51ad2f14898b95b",
                "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce
                 47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e",
            ),
            (
                "abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
                "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
                "3391fdddfc8dc7393707a65b1b4709397cf8b1d162af05abfe8f450de5f36bc6
                 b0455a8520bc4e6f5fe95b1fe3c8452b",
                "204a8fc6dda82f0a0ced7beb8e08a41657c16ef468b228a8279be331a703c335
                 96fd15c13b1b07f9aa1d3bea57789ca031ad85c7a71dd70354ec631238ca3445",
            ),
            (
                "abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu",
                "cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1",
                "09330c33f71147e83d192fc782cd1b4753111b173b3b05d22fa08086e3b0f712
                 fcc7c71a557e2db966c3e9fa91746039",
                "8e959b75dae313da8cf4f72814fc143f8f7779c6eb9f7fa17299aeadb6889018
                 501d289e4900f7e4331b99dec4b5433ac7d329eeb6dd26545e96e55b874be909",
            ),
            (
                long.as_str(),
                "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0",
                "9d0e1809716474cb086e834e310a4a1ced149e9c00f248527972cec5704c2a5b
                 07b8b3dc38ecc4ebae97ddd87f3d8985",
                "e718483d0ce769644e2e42c7bc15b4638e1f98b13b2044285632a803afa973eb
                 de0ff244877ea60a4cb0432ce577c31beb009c5c2c49aa2e4eadb217ad8cc09b",
            ),
        ] {
            let (head, tail) = text.as_bytes().split_at(text.len() / 3);
            for parts in [&[text.as_bytes()][..], &[head, b"", tail]] {
                assert_eq!(sha256(parts).as_slice(), hex(short));
                assert_eq!(sha384(parts).as_slice(), hex(middle));
                assert_eq!(sha512(parts).as_slice(), hex(full));
            }
        }
    }

    /// 長度在填補邊界附近時，分段與整段的結果相同，且各長度的結果不同。
    #[test]
    fn sha_2_handles_every_padding_length() {
        let data = [0x61; 260];
        let mut seen = std::collections::HashSet::new();
        for length in 0..=data.len() {
            let (head, tail) = data[..length].split_at(length / 2);
            assert_eq!(sha256(&[head, tail]), sha256(&[&data[..length]]));
            assert_eq!(sha512(&[head, tail]), sha512(&[&data[..length]]));
            assert!(seen.insert(sha512(&[&data[..length]])), "{length}");
        }
    }
}
