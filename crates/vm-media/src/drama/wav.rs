use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
};

pub(super) fn pcm_duration_ms(file: &mut File, max_bytes: u64) -> Option<u32> {
    parse_pcm_duration_ms(file, max_bytes).ok()
}

fn parse_pcm_duration_ms(file: &mut File, max_bytes: u64) -> io::Result<u32> {
    let length = file.metadata()?.len();
    if length > max_bytes {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut header = [0; 12];
    file.read_exact(&mut header)?;
    let riff_end = u64::from(u32::from_le_bytes(header[4..8].try_into().unwrap())) + 8;
    if &header[..4] != b"RIFF" || &header[8..] != b"WAVE" || riff_end > length {
        return Err(io::ErrorKind::InvalidData.into());
    }

    let mut layout = None;
    let mut position = 12;
    while position + 8 <= riff_end {
        let mut header = [0; 8];
        file.read_exact(&mut header)?;
        let size = u64::from(u32::from_le_bytes(header[4..].try_into().unwrap()));
        let content_end = position + 8 + size;
        position = content_end + (size % 2);
        if content_end > riff_end {
            break;
        }
        match &header[..4] {
            b"fmt " if size >= 16 => layout = Some(pcm_layout(file)?),
            b"data" => {
                let (bytes_per_sec, block_align) = layout.ok_or(io::ErrorKind::InvalidData)?;
                if size == 0 || size % u64::from(block_align) != 0 {
                    break;
                }
                let millis = (size * 1_000).div_ceil(u64::from(bytes_per_sec));
                return u32::try_from(millis).map_err(|_| io::ErrorKind::InvalidData.into());
            }
            _ => {}
        }
        file.seek(SeekFrom::Start(position))?;
    }
    Err(io::ErrorKind::InvalidData.into())
}

fn pcm_layout(file: &mut File) -> io::Result<(u32, u16)> {
    let mut format = [0; 16];
    file.read_exact(&mut format)?;
    let encoding = u16::from_le_bytes(format[0..2].try_into().unwrap());
    let channels = u16::from_le_bytes(format[2..4].try_into().unwrap());
    let rate = u32::from_le_bytes(format[4..8].try_into().unwrap());
    let bytes_per_sec = u32::from_le_bytes(format[8..12].try_into().unwrap());
    let block_align = u16::from_le_bytes(format[12..14].try_into().unwrap());
    let bits = u16::from_le_bytes(format[14..16].try_into().unwrap());
    if encoding == 1
        && (1..=8).contains(&channels)
        && (8_000..=192_000).contains(&rate)
        && matches!(bits, 8 | 16 | 24 | 32)
        && block_align == channels * (bits / 8)
        && bytes_per_sec == rate * u32::from(block_align)
    {
        return Ok((bytes_per_sec, block_align));
    }
    Err(io::ErrorKind::InvalidData.into())
}
