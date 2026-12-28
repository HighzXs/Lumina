//! Fotos de janela guardadas compactadas (XPRESS, do Windows), sem perda: uma tela cheia ocupa 8 MB e
//! o dock segura até três delas à espera de uma animação.

use windows::Win32::Storage::Compression::{
    COMPRESS_ALGORITHM_XPRESS, COMPRESSOR_HANDLE, CloseCompressor, CloseDecompressor, Compress, CreateCompressor,
    CreateDecompressor, Decompress,
};

pub struct Packed {
    data: Vec<u8>,
    /// Pixels.
    len: usize,
}

/// `None` = não compactou (fica como está).
pub fn pack(px: &[u32]) -> Option<Packed> {
    let bytes = px.len() * 4;
    unsafe {
        let mut c = COMPRESSOR_HANDLE::default();
        CreateCompressor(COMPRESS_ALGORITHM_XPRESS, None, &mut c).ok()?;
        // Se não couber no tamanho original, não vale a pena.
        let mut data = vec![0u8; bytes];
        let mut used = 0;
        let ok = Compress(c, Some(px.as_ptr() as _), bytes, Some(data.as_mut_ptr() as _), bytes, &mut used).is_ok();
        let _ = CloseCompressor(c);
        if !ok {
            return None;
        }
        data.truncate(used);
        data.shrink_to_fit();
        Some(Packed { data, len: px.len() })
    }
}

impl Packed {
    pub fn unpack(&self) -> Option<Vec<u32>> {
        unsafe {
            let mut d = Default::default();
            CreateDecompressor(COMPRESS_ALGORITHM_XPRESS, None, &mut d).ok()?;
            let mut px = vec![0u32; self.len];
            let mut got = 0;
            let ok = Decompress(d, Some(self.data.as_ptr() as _), self.data.len(), Some(px.as_mut_ptr() as _), self.len * 4, Some(&mut got)).is_ok();
            let _ = CloseDecompressor(d);
            (ok && got == self.len * 4).then_some(px)
        }
    }

    #[cfg(test)]
    pub fn bytes(&self) -> usize {
        self.data.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volta_igual() {
        let flat = vec![0xFF20_3040u32; 1920 * 1000];
        let p = pack(&flat).unwrap();
        assert!(p.bytes() < flat.len() / 10);
        assert_eq!(p.unpack().unwrap(), flat);
        let mixed: Vec<u32> = (0..50_000u32).map(|i| if i % 97 < 60 { 0xFFFF_FFFF } else { i.wrapping_mul(2_654_435_761) | 0xFF00_0000 }).collect();
        if let Some(p) = pack(&mixed) {
            assert_eq!(p.unpack().unwrap(), mixed);
        }
    }

    /// Tela de verdade: `cargo test --release compacta_a_tela -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn compacta_a_tela() {
        for x in [10, 1930] {
            let m = crate::screen::monitor_of(windows::Win32::Foundation::RECT { left: x, top: 10, right: x + 10, bottom: 20 });
            let Some(px) = crate::screen::read(m, m, 1) else { continue };
            let px: Vec<u32> = px.chunks_exact(4).map(|p| u32::from_le_bytes([p[0], p[1], p[2], p[3]])).collect();
            for _ in 0..3 {
                let at = std::time::Instant::now();
                let Some(p) = pack(&px) else { println!("nao compactou"); continue };
                let a = at.elapsed().as_secs_f64() * 1e3;
                let at = std::time::Instant::now();
                let back = p.unpack().unwrap();
                let b = at.elapsed().as_secs_f64() * 1e3;
                assert!(back == px);
                println!("monitor em {}: {:.1} MB -> {:.1} MB, compactar {a:.0} ms, abrir {b:.0} ms", m.left, px.len() as f64 / 262144.0, p.bytes() as f64 / 1048576.0);
            }
        }
    }
}
