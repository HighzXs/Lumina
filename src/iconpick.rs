//! Ícone escolhido pelo usuário para um app do dock (botão direito > "Trocar ícone…").
//!
//! A troca é uma linha `nome.exe=imagem` no `icons.txt`; o dock nota a mudança do arquivo sozinho e
//! pede os ícones de novo. A imagem é copiada para `%APPDATA%\Lumina\icons`, então apagar o original
//! não desfaz a troca. A janela de escolher arquivo abre num processo à parte (o mesmo exe com
//! `--icon <fonte>`): ela carrega extensões do Explorer que ficariam na memória do dock para sempre.

use std::path::{Path, PathBuf};

use tiny_skia::Pixmap;
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_CANCELLED, GENERIC_READ, GetLastError};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmapFrameDecode, IWICImagingFactory,
    WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FileOpenDialog, IFileOpenDialog, SIGDN_FILESYSPATH};
use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND, MessageBoxW};
use windows::core::{HSTRING, PCWSTR, w};

use crate::i18n::tr;

const ARG: &str = "--icon";
const TYPES: [&str; 7] = ["png", "ico", "jpg", "jpeg", "bmp", "webp", "gif"];
/// Lado máximo da imagem aceita: acima disto a leitura gastaria centenas de MB.
const MAX_SIDE: u32 = 10_000;

/// Abre a escolha de ícone para `source`, sem segurar o dock.
pub fn choose(source: &str) {
    let source = source.to_string();
    crate::bg::spawn(move || {
        let Ok(exe) = std::env::current_exe() else { return };
        match std::process::Command::new(exe).arg(ARG).arg(source).spawn() {
            Ok(child) => {
                // Sem isto a janela pode nascer atrás das outras.
                let _ = unsafe { AllowSetForegroundWindow(child.id()) };
            }
            Err(e) => crate::log::line(&format!("trocar ícone: não abriu a escolha ({e})")),
        }
    });
}

/// Corpo do processo da escolha. Devolve `true` se o processo foi aberto para isso.
pub fn run_if_requested() -> bool {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some(ARG) {
        return false;
    }
    let Some(source) = args.next() else { return true };
    crate::i18n::initialize();
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        // Uma escolha por vez.
        let _single = CreateMutexW(None, true, w!("Lumina.IconPick"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return true;
        }
        let image = match ask(&source) {
            Ok(p) => p,
            Err(e) => {
                // Cancelar também chega como erro.
                if e.code() != ERROR_CANCELLED.to_hresult() {
                    crate::log::line(&format!("trocar ícone: a janela de escolha falhou ({e})"));
                }
                return true;
            }
        };
        if let Err(why) = import(&crate::apps::icons_path(), &crate::apps::icon_key(&source), &image) {
            crate::log::line(&format!("trocar ícone: {why}"));
            MessageBoxW(None, &HSTRING::from(tr(why)), w!("Lumina"), MB_OK | MB_ICONWARNING | MB_SETFOREGROUND);
        }
    }
    true
}

/// Janela do Windows para escolher a imagem.
fn ask(source: &str) -> windows::core::Result<PathBuf> {
    unsafe {
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        let name = HSTRING::from(tr("Imagens"));
        let spec = HSTRING::from(TYPES.map(|t| format!("*.{t}")).join(";"));
        dialog.SetFileTypes(&[COMDLG_FILTERSPEC { pszName: PCWSTR(name.as_ptr()), pszSpec: PCWSTR(spec.as_ptr()) }])?;
        let title = format!("{}: {}", tr("Escolha o novo ícone"), crate::apps::display_name(source));
        let _ = dialog.SetTitle(&HSTRING::from(title));
        let _ = dialog.SetOptions(dialog.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST);
        dialog.Show(None)?;
        let path = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let text = path.to_string();
        CoTaskMemFree(Some(path.0 as *const _));
        Ok(PathBuf::from(text?))
    }
}

/// Copia a imagem para a pasta de ícones e aponta `key` para a cópia em `list` (`icons.txt`).
fn import(list: &Path, key: &str, image: &Path) -> Result<(), &'static str> {
    if load(image, 64).is_none() {
        return Err("Não consegui abrir essa imagem. Tente um PNG ou ICO.");
    }
    const SAVE: &str = "Não consegui salvar o ícone.";
    let dir = list.with_file_name("icons");
    std::fs::create_dir_all(&dir).map_err(|_| SAVE)?;
    let name: String = key.chars().map(|c| if c.is_alphanumeric() || ".-_".contains(c) { c } else { '_' }).collect();
    // Nome novo a cada troca: a cópia em uso nunca é sobrescrita no meio.
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let ext = image.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let copy = dir.join(format!("{name}-{stamp}.{ext}"));
    std::fs::copy(image, &copy).map_err(|_| SAVE)?;
    assign(list, key, Some(&copy)).map_err(|_| {
        let _ = std::fs::remove_file(&copy);
        SAVE
    })
}

/// Volta `source` ao ícone original.
pub fn restore(source: &str) {
    if let Err(e) = assign(&crate::apps::icons_path(), &crate::apps::icon_key(source), None) {
        crate::log::line(&format!("ícone original: não gravou o icons.txt ({e})"));
    }
}

/// Troca (ou tira) a linha de `key`, sem mexer nas outras, e apaga a cópia que ela usava.
fn assign(list: &Path, key: &str, image: Option<&Path>) -> std::io::Result<()> {
    let text = match std::fs::read_to_string(list) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let (old, mut keep): (Vec<&str>, Vec<&str>) =
        text.lines().partition(|l| l.split_once('=').is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case(key)));
    let line = image.map(|p| format!("{key}={}", p.display()));
    keep.extend(line.as_deref());
    let mut out = keep.join("\n");
    out.push('\n');
    // Grava ao lado e troca de uma vez: o dock nunca lê pela metade.
    let temp = list.with_extension("tmp");
    std::fs::write(&temp, out)?;
    std::fs::rename(&temp, list)?;
    // Só as cópias desta pasta; um ícone apontado à mão para outro lugar fica onde está.
    let dir = list.with_file_name("icons");
    for path in old.iter().filter_map(|l| l.split_once('=')).map(|(_, v)| PathBuf::from(v.trim())) {
        if path.parent() == Some(&dir) && Some(path.as_path()) != image {
            let _ = std::fs::remove_file(path);
        }
    }
    Ok(())
}

/// O arquivo é uma imagem que [`load`] lê? (O resto continua com o ícone que o Windows dá.)
pub fn is_image(path: &str) -> bool {
    Path::new(path).extension().is_some_and(|e| TYPES.iter().any(|t| e.eq_ignore_ascii_case(t)))
}

/// A imagem como ícone de `size` pixels, sem margens vazias. Foto (sem transparência) vira um
/// quadrado de cantos redondos.
pub fn load(path: &Path, size: i32) -> Option<Pixmap> {
    let size = size.max(1) as u32;
    // Mede numa leitura maior e lê de novo com o desenho (sem as margens) já no tamanho certo.
    let first = decode(path, size.max(256))?;
    if first.data().chunks_exact(4).all(|p| p[3] == 255) {
        return photo(path, size, &first);
    }
    let full = first.width().max(first.height());
    let cut = crate::apps::trim_transparent(first)?;
    let drawn = cut.width().max(cut.height()).max(1);
    decode(path, (size * full / drawn).min(1024)).and_then(crate::apps::trim_transparent)
}

fn photo(path: &Path, size: u32, first: &Pixmap) -> Option<Pixmap> {
    let (long, short) = (first.width().max(first.height()), first.width().min(first.height()));
    let whole = decode(path, (size * long / short.max(1)).min(4096))?;
    let side = whole.width().min(whole.height());
    let (x, y) = ((whole.width() - side) / 2, (whole.height() - side) / 2);
    let mut out = whole.clone_rect(tiny_skia::IntRect::from_xywh(x as i32, y as i32, side, side)?)?;
    let s = side as f32;
    let shape = crate::topbar::rounded_rect(0.0, 0.0, s, s, s * 0.22)?;
    let mut mask = tiny_skia::Mask::new(side, side)?;
    mask.fill_path(&shape, tiny_skia::FillRule::Winding, true, tiny_skia::Transform::identity());
    out.apply_mask(&mask);
    Some(out)
}

/// Lê a imagem com o lado maior em `side` pixels (RGBA pré-multiplicado).
fn decode(path: &Path, side: u32) -> Option<Pixmap> {
    unsafe {
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let decoder = wic
            .CreateDecoderFromFilename(&HSTRING::from(path), None, GENERIC_READ, WICDecodeMetadataCacheOnDemand)
            .ok()?;
        // O .ico guarda vários tamanhos: vale o maior.
        let mut best: Option<(u32, u32, IWICBitmapFrameDecode)> = None;
        for i in 0..decoder.GetFrameCount().ok()?.min(64) {
            let Ok(frame) = decoder.GetFrame(i) else { continue };
            let (mut w, mut h) = (0, 0);
            if frame.GetSize(&mut w, &mut h).is_ok() && best.as_ref().is_none_or(|b| w > b.0) {
                best = Some((w, h, frame));
            }
        }
        let (w, h, frame) = best?;
        if w == 0 || h == 0 || w.max(h) > MAX_SIDE {
            return None;
        }
        // Pré-multiplica antes de reduzir: senão a cor escondida no transparente vaza na borda.
        let color = wic.CreateFormatConverter().ok()?;
        color
            .Initialize(&frame, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)
            .ok()?;
        let k = side as f32 / w.max(h) as f32;
        let (tw, th) = (((w as f32 * k).round() as u32).max(1), ((h as f32 * k).round() as u32).max(1));
        let scaler = wic.CreateBitmapScaler().ok()?;
        scaler.Initialize(&color, tw, th, WICBitmapInterpolationModeFant).ok()?;
        let mut data = vec![0u8; (tw * th * 4) as usize];
        scaler.CopyPixels(std::ptr::null(), tw * 4, &mut data).ok()?;
        for p in data.chunks_exact_mut(4) {
            p.swap(0, 2);
        }
        Pixmap::from_vec(data, tiny_skia::IntSize::from_wh(tw, th)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lumina-icon-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        dir
    }

    /// BMP de 32 bits com máscara de alfa (o formato mais simples de escrever à mão).
    fn bmp(path: &Path, w: i32, h: i32, at: impl Fn(i32, i32) -> [u8; 4]) {
        let mut b = Vec::new();
        b.extend(b"BM");
        b.extend((122 + w * h * 4).to_le_bytes());
        b.extend([0; 4]);
        b.extend(122i32.to_le_bytes());
        b.extend(108i32.to_le_bytes());
        b.extend(w.to_le_bytes());
        b.extend((-h).to_le_bytes());
        b.extend(1u16.to_le_bytes());
        b.extend(32u16.to_le_bytes());
        b.extend(3u32.to_le_bytes());
        b.extend([0; 20]);
        for mask in [0x00FF0000u32, 0x0000FF00, 0x000000FF, 0xFF000000, 0x73524742] {
            b.extend(mask.to_le_bytes());
        }
        b.extend([0; 48]);
        for y in 0..h {
            for x in 0..w {
                let [r, g, bl, a] = at(x, y);
                b.extend([bl, g, r, a]);
            }
        }
        std::fs::write(path, b).unwrap();
    }

    #[test]
    fn trocar_e_voltar_nao_mexe_nos_outros() {
        let dir = folder("lista");
        let list = dir.join("icons.txt");
        let outside = dir.join("meu.ico");
        std::fs::write(&outside, "x").unwrap();
        std::fs::write(&list, format!("# nota\nOutro.exe=C:\\a.ico\nApp.exe={}\n", outside.display())).unwrap();
        let image = dir.join("azul.BMP");
        bmp(&image, 32, 32, |_, _| [0, 0, 255, 255]);

        import(&list, "app.exe", &image).unwrap();
        let text = std::fs::read_to_string(&list).unwrap();
        assert!(text.starts_with("# nota\nOutro.exe=C:\\a.ico\napp.exe="), "{text}");
        assert!(outside.exists(), "arquivo do usuário fora da pasta não se apaga");
        let copies = || std::fs::read_dir(dir.join("icons")).unwrap().count();
        assert_eq!(copies(), 1);

        std::thread::sleep(std::time::Duration::from_millis(5));
        import(&list, "app.exe", &image).unwrap();
        assert_eq!(copies(), 1, "a cópia antiga sai");

        assign(&list, "APP.exe", None).unwrap();
        assert_eq!(std::fs::read_to_string(&list).unwrap(), "# nota\nOutro.exe=C:\\a.ico\n");
        assert_eq!(copies(), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn arquivo_que_nao_e_imagem_nao_troca_nada() {
        let dir = folder("falso");
        let (list, fake) = (dir.join("icons.txt"), dir.join("falso.png"));
        std::fs::write(&fake, "não sou imagem").unwrap();
        assert!(import(&list, "app.exe", &fake).is_err());
        assert!(!list.exists() && !dir.join("icons").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn imagem_vira_icone() {
        let dir = folder("imagem");
        // Desenho vermelho de 40 px no meio de 200 px vazios: sai sem margem e no tamanho pedido.
        let art = dir.join("a.bmp");
        bmp(&art, 200, 200, |x, y| if (80..120).contains(&x) && (80..120).contains(&y) { [255, 0, 0, 255] } else { [0; 4] });
        let icon = load(&art, 64).unwrap();
        assert!((60..=68).contains(&icon.width()), "{}", icon.width());
        let mid = icon.pixel(icon.width() / 2, icon.height() / 2).unwrap();
        assert_eq!((mid.red(), mid.blue(), mid.alpha()), (255, 0, 255));

        // Foto larga: quadrado do meio, com os cantos redondos.
        let wide = dir.join("b.bmp");
        bmp(&wide, 300, 100, |x, _| if (100..200).contains(&x) { [0, 200, 0, 255] } else { [255, 0, 0, 255] });
        let icon = load(&wide, 64).unwrap();
        assert_eq!((icon.width(), icon.height()), (64, 64));
        assert_eq!(icon.pixel(0, 0).unwrap().alpha(), 0);
        assert_eq!(icon.pixel(32, 32).unwrap().green(), 200);
        let _ = std::fs::remove_dir_all(dir);
    }
}
