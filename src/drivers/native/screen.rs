use std::{io::Write, ptr::null_mut};
use windows::{
    core::{Error, Result},
    Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap},
    Media::Ocr::OcrEngine,
    Storage::Streams::DataWriter,
    Win32::Foundation::E_FAIL,
};
use windows_sys::Win32::{Graphics::Gdi::*, UI::WindowsAndMessaging::*};
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Capture,
    Ocr,
}
fn pixels() -> Result<(i32, i32, Vec<u8>)> {
    unsafe {
        let (w, h) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        if w <= 0 || h <= 0 || i64::from(w) * i64::from(h) > 33_554_432 {
            return Err(Error::from_hresult(E_FAIL));
        }
        let mut bytes = vec![0u8; (w * h * 4) as usize];
        let screen = GetDC(null_mut());
        if screen.is_null() {
            return Err(Error::from_thread());
        }
        let memory = CreateCompatibleDC(screen);
        let bitmap = CreateCompatibleBitmap(screen, w, h);
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: 40,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        let ok = if memory.is_null() || bitmap.is_null() {
            false
        } else {
            let old = SelectObject(memory, bitmap);
            let copied = !old.is_null() && BitBlt(memory, 0, 0, w, h, screen, 0, 0, SRCCOPY) != 0;
            SelectObject(memory, old);
            copied
                && GetDIBits(
                    screen,
                    bitmap,
                    0,
                    h as u32,
                    bytes.as_mut_ptr().cast(),
                    &mut info,
                    DIB_RGB_COLORS,
                ) == h
        };
        DeleteObject(bitmap);
        DeleteDC(memory);
        ReleaseDC(null_mut(), screen);
        if !ok {
            return Err(Error::from_hresult(E_FAIL));
        }
        for a in bytes.iter_mut().skip(3).step_by(4) {
            *a = 255;
        }
        Ok((w, h, bytes))
    }
}
fn bmp_header(w: i32, h: i32) -> [u8; 54] {
    let mut header = [0u8; 54];
    header[..2].copy_from_slice(b"BM");
    for (i, n) in [(2, 54 + w * h * 4), (10, 54), (14, 40), (18, w), (22, -h)] {
        header[i..i + 4].copy_from_slice(&n.to_le_bytes());
    }
    header[26] = 1;
    header[28] = 32;
    header
}
pub fn execute(cmd: Command) -> Result<String> {
    let (w, h, data) = pixels()?;
    match cmd {
        Command::Ocr => {
            let writer = DataWriter::new()?;
            writer.WriteBytes(&data)?;
            let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
                &writer.DetachBuffer()?,
                BitmapPixelFormat::Bgra8,
                w,
                h,
            )?;
            let text = OcrEngine::TryCreateFromUserProfileLanguages()?
                .RecognizeAsync(&bitmap)?
                .join()?
                .Text()?;
            Ok(text.to_string_lossy().chars().take(160).collect())
        }
        Command::Capture => {
            let home =
                std::env::var_os("USERPROFILE").ok_or_else(|| Error::from_hresult(E_FAIL))?;
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis();
            let name = format!("Skyrise-{stamp}.bmp");
            let path = std::path::PathBuf::from(home).join("Pictures").join(&name);
            let mut file =
                std::fs::File::create_new(path).map_err(|_| Error::from_hresult(E_FAIL))?;
            file.write_all(&bmp_header(w, h))
                .and_then(|_| file.write_all(&data))
                .map_err(|_| Error::from_hresult(E_FAIL))?;
            Ok(format!("Saved Pictures/{name}"))
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn top_down_bitmap() {
        let header = bmp_header(1, 2);
        assert_eq!(&header[..2], b"BM");
        assert_eq!(header[2], 62);
        assert_eq!(&header[22..26], &(-2i32).to_le_bytes());
    }
}
