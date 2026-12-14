use alloc::{string::String, vec, vec::Vec};

use crate::{
    boot_log,
    driver::io::block::{BlockDevice, Partition},
};

const GPT_MAGIC: [u8; 8] = *b"EFI PART";

#[repr(C)]
pub struct GPTPartitionTable {
    pub revision: u32,
    pub guid: u128,
    pub partitions: Vec<Partition>,
}

fn le_u32(b: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b[off..off + 4].try_into().ok()?))
}
fn le_u64(b: &[u8], off: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b[off..off + 8].try_into().ok()?))
}
fn le_u128(b: &[u8], off: usize) -> Option<u128> {
    Some(u128::from_le_bytes(b[off..off + 16].try_into().ok()?))
}

fn read_utf16le(b: &[u8], off: usize) -> String {
    let mut units = Vec::new();
    for chunk in b[off..off + 72].chunks_exact(2) {
        let u = u16::from_le_bytes([chunk[0], chunk[1]]);
        if u == 0 {
            break;
        }
        units.push(u);
    }
    char::decode_utf16(units)
        .map(|c| c.unwrap_or('\u{FFFD}'))
        .collect()
}

pub fn find_gpt<B: BlockDevice + ?Sized>(block_device: &B) -> Option<GPTPartitionTable> {
    let sector_size = block_device.sector_size() as usize;
    if sector_size < 92 {
        boot_log!("! GPT sector too small: {}", sector_size);
        return None;
    }

    let mut buffer = vec![0u8; sector_size];
    let result = block_device.read_sectors(1, 1, buffer.as_mut_slice());

    if let Err(err) = result {
        boot_log!("! GPT header read LBA=1 failed: {:?}", err);
        return None;
    }

    if buffer[0..8] != GPT_MAGIC {
        boot_log!("! GPT LBA=1 expected EFI PART, got {:02x?}", &buffer[..8]);
        return None;
    }

    let Some(revision) = le_u32(buffer.as_slice(), 0x8) else {
        return None;
    };
    let Some(guid) = le_u128(buffer.as_slice(), 0x38) else {
        return None;
    };
    let Some(partition_entry_lba_start) = le_u64(buffer.as_slice(), 0x48) else {
        return None;
    };
    let Some(partition_entry_count) = le_u32(buffer.as_slice(), 0x50) else {
        return None;
    };
    let Some(partition_entry_size) = le_u32(buffer.as_slice(), 0x54) else {
        return None;
    };

    boot_log!(
        "GPT entries LBA={} count={} stride={}",
        partition_entry_lba_start,
        partition_entry_count,
        partition_entry_size
    );
    if partition_entry_count == 0 || partition_entry_size < 128 {
        boot_log!("! Invalid GPT entry count or size");
        return None;
    }

    let total_bytes = partition_entry_count as usize * partition_entry_size as usize;
    let sectors = total_bytes.div_ceil(sector_size);
    let mut entries_buf = vec![0u8; sectors * sector_size];
    if let Err(err) =
        block_device.read_sectors(partition_entry_lba_start, sectors as u32, &mut entries_buf)
    {
        boot_log!(
            "! GPT table read LBA={} sectors={} failed: {:?}",
            partition_entry_lba_start,
            sectors,
            err
        );
        return None;
    }

    let mut partitions = Vec::<Partition>::with_capacity(partition_entry_count as usize);

    for n in 0..partition_entry_count {
        let partition_entry_base = (n * partition_entry_size) as usize;
        let unique_partition_guid = le_u128(buffer.as_slice(), 0x10)?;
        let start = le_u64(entries_buf.as_slice(), partition_entry_base + 0x20)?;
        let end = le_u64(entries_buf.as_slice(), partition_entry_base + 0x28)?;

        if unique_partition_guid == 0 || start == 0 || end == 0 {
            continue;
        }

        partitions.push(Partition {
            partition_type_guid: le_u128(entries_buf.as_slice(), partition_entry_base + 0x0)?,
            unique_partition_guid: le_u128(entries_buf.as_slice(), partition_entry_base + 0x10)?,
            start,
            end,
            name: read_utf16le(&entries_buf.as_slice(), partition_entry_base + 0x38),
        });
    }

    boot_log!(
        "GPT usable entries={} named boot={} root={}",
        partitions.len(),
        partitions.iter().filter(|p| p.name == "boot").count(),
        partitions.iter().filter(|p| p.name == "root").count()
    );
    return Some(GPTPartitionTable {
        revision,
        guid,
        partitions,
    });
}
