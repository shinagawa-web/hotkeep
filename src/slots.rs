pub const SLOTS: usize = 16384;
const POLYNOMIAL: u16 = 0x1021;

static TABLES: [[u16; 256]; 8] = {
    let mut tables = [[0; 256]; 8];
    let mut place = 0;
    while place < 8 * 256 {
        let (table, byte) = (place / 256, place % 256);
        let mut sum = match table {
            0 => (byte as u16) << 8,
            _ => tables[table - 1][byte],
        };
        let mut bit = 0;
        while bit < 8 {
            sum = (sum << 1) ^ ((sum >> 15) * POLYNOMIAL);
            bit += 1;
        }
        tables[table][byte] = sum;
        place += 1;
    }
    tables
};

fn find_tag(key: &[u8]) -> &[u8] {
    if let Some(open) = key.iter().position(|byte| *byte == b'{')
        && let after = &key[open + 1..]
        && let Some(length) = after.iter().position(|byte| *byte == b'}')
        && length > 0
    {
        return &after[..length];
    }
    key
}

pub fn find_slot(key: &[u8]) -> usize {
    let (chunks, rest) = find_tag(key).as_chunks::<8>();
    let sum = chunks.iter().fold(0, |sum: u16, chunk| {
        let mixed = u64::from_be_bytes(*chunk) ^ (u64::from(sum) << 48);
        let bytes = mixed.to_be_bytes();
        let places = bytes.iter().zip(TABLES.iter().rev());
        places.fold(0, |sum, (byte, table)| sum ^ table[usize::from(*byte)])
    });
    let sum = rest.iter().fold(sum, |sum, byte| {
        let [high, low] = sum.to_be_bytes();
        u16::from(low) << 8 ^ TABLES[0][usize::from(high ^ byte)]
    });
    usize::from(sum) % SLOTS
}

pub fn may_leave_slot(pattern: &[u8], key: &[u8]) -> bool {
    let Some(star) = pattern.iter().position(|byte| *byte == b'*') else {
        return find_slot(pattern) != find_slot(key);
    };
    let before = &pattern[..star];
    find_tag(before).len() == before.len() || find_slot(before) != find_slot(key)
}
