//! OCR using the OCR engine built into Windows 10/11 (Windows.Media.Ocr).

use std::path::Path;

use windows::Foundation::IAsyncOperation;
use windows::Graphics::Imaging::{BitmapDecoder, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::{FileAccessMode, StorageFile};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
use windows::core::HSTRING;

/// Recognises text in an image file (PNG, JPEG, BMP, TIFF...) using the installed
/// Windows OCR language packs. Returns the text with lines separated by newlines.
pub fn recognize_file(path: &Path) -> Result<String, String> {
    if !path.exists() {
        return Err(format!("File not found: {}", path.display()));
    }
    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
        let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let text_path: String = abs
            .to_string_lossy()
            .trim_start_matches(r"\\?\")
            .to_string();
        let file: StorageFile = wait(StorageFile::GetFileFromPathAsync(&HSTRING::from(
            text_path.as_str(),
        )))
        .map_err(|e| format!("Could not open image: {e}"))?;
        let stream = wait(file.OpenAsync(FileAccessMode::Read))
            .map_err(|e| format!("Could not read image: {e}"))?;
        let decoder = wait(BitmapDecoder::CreateAsync(&stream))
            .map_err(|e| format!("Unsupported image: {e}"))?;
        let bitmap: SoftwareBitmap = wait(decoder.GetSoftwareBitmapAsync())
            .map_err(|e| format!("Could not decode image: {e}"))?;
        let engine = OcrEngine::TryCreateFromUserProfileLanguages().map_err(|_| {
            "No OCR language pack is installed. Add a language in Windows Settings > Language."
                .to_string()
        })?;
        let result =
            wait(engine.RecognizeAsync(&bitmap)).map_err(|e| format!("OCR failed: {e}"))?;
        let text = result.Text().map_err(|e| e.to_string())?;
        Ok(text.to_string_lossy())
    }
}

unsafe fn wait<T: windows::core::RuntimeType>(
    op: windows::core::Result<IAsyncOperation<T>>,
) -> windows::core::Result<T> {
    let op = op?;
    op.get()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_is_reported() {
        let err = recognize_file(Path::new("definitely-not-here.png")).unwrap_err();
        assert!(err.contains("File not found"));
    }
}
