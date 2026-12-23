//! kore 桌面管理面板 GUI 入口。
//!
//! 正常模式启动 Slint 窗口；`--render-frame <out.png>` 用软件渲染器把当前视图
//! 渲染成一帧 PNG，便于在没有显示会话的 VM 里取证。

use std::error::Error;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType, Rgb565Pixel};
use slint::platform::{Platform, PlatformError, WindowAdapter};

slint::include_modules!();

const USAGE: &str = "\
kore 桌面管理面板（Slint GUI 骨架）

用法：
  kore-panel-desktop                         启动 GUI
  kore-panel-desktop --render-frame <out.png> 无显示环境渲染一帧 PNG 后退出

渲染选项：
  --render-size <宽>x<高>    默认 1180x760（最小 390x320）
  --render-view <login|shell> 默认 login
  --render-page <0-6>        shell 视图的页面，默认 0（概览）
  --render-theme <dark|light> 默认 dark
  -h, --help                显示本帮助
";

struct HeadlessPlatform {
    window: Rc<MinimalSoftwareWindow>,
}

impl Platform for HeadlessPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(self.window.clone())
    }
}

#[derive(Clone, Copy)]
enum View {
    Login,
    Shell,
}

struct RenderOptions {
    out: PathBuf,
    width: usize,
    height: usize,
    view: View,
    page: i32,
    dark: bool,
}

enum Mode {
    Gui,
    Render(RenderOptions),
    Help,
}

fn main() -> Result<(), Box<dyn Error>> {
    match parse_args(std::env::args().skip(1))? {
        Mode::Help => {
            println!("{USAGE}");
            Ok(())
        }
        Mode::Gui => run_gui(),
        Mode::Render(options) => render_frame(options),
    }
}

fn run_gui() -> Result<(), Box<dyn Error>> {
    let ui = AppWindow::new()?;
    ui.run()?;
    Ok(())
}

fn parse_args(args: impl Iterator<Item = String>) -> Result<Mode, Box<dyn Error>> {
    let args: Vec<String> = args.collect();
    let mut out: Option<PathBuf> = None;
    let mut width = 1180usize;
    let mut height = 760usize;
    let mut view = View::Login;
    let mut page = 0i32;
    let mut dark = true;
    let mut index = 0;

    while index < args.len() {
        match args[index].as_str() {
            "-h" | "--help" => return Ok(Mode::Help),
            "--render-frame" => {
                index += 1;
                out = Some(PathBuf::from(args.get(index).ok_or_else(|| {
                    invalid("--render-frame 需要一个输出路径")
                })?));
            }
            "--render-size" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| invalid("--render-size 需要 <宽>x<高>"))?;
                let (w, h) = value
                    .split_once('x')
                    .ok_or_else(|| invalid("--render-size 的格式是 <宽>x<高>，例如 390x844"))?;
                width = w.parse()?;
                height = h.parse()?;
                if width < 390 || height < 320 {
                    return Err(invalid("--render-size 最小为 390x320"));
                }
            }
            "--render-view" => {
                index += 1;
                view = match args.get(index).map(String::as_str) {
                    Some("login") => View::Login,
                    Some("shell") => View::Shell,
                    _ => return Err(invalid("--render-view 只接受 login 或 shell")),
                };
            }
            "--render-page" => {
                index += 1;
                page = args
                    .get(index)
                    .ok_or_else(|| invalid("--render-page 需要 0-6"))?
                    .parse()?;
                if !(0..=6).contains(&page) {
                    return Err(invalid("--render-page 取值范围是 0-6"));
                }
            }
            "--render-theme" => {
                index += 1;
                dark = match args.get(index).map(String::as_str) {
                    Some("dark") => true,
                    Some("light") => false,
                    _ => return Err(invalid("--render-theme 只接受 dark 或 light")),
                };
            }
            other => return Err(invalid(&format!("未知参数：{other}"))),
        }
        index += 1;
    }

    match out {
        Some(out) => Ok(Mode::Render(RenderOptions { out, width, height, view, page, dark })),
        None => Ok(Mode::Gui),
    }
}

fn invalid(message: &str) -> Box<dyn Error> {
    io::Error::new(io::ErrorKind::InvalidInput, message.to_string()).into()
}

fn render_frame(options: RenderOptions) -> Result<(), Box<dyn Error>> {
    let window = MinimalSoftwareWindow::new(RepaintBufferType::ReusedBuffer);
    slint::platform::set_platform(Box::new(HeadlessPlatform { window: window.clone() }))
        .map_err(|error| io::Error::new(io::ErrorKind::Other, format!("初始化无头渲染平台失败：{error}")))?;

    let ui = AppWindow::new()?;
    ui.set_dark_mode(options.dark);
    match options.view {
        View::Login => ui.set_logged_in(false),
        View::Shell => {
            ui.set_logged_in(true);
            ui.set_current_page(options.page);
        }
    }

    ui.show()?;
    window.set_size(slint::PhysicalSize::new(
        options.width as u32,
        options.height as u32,
    ));
    slint::platform::update_timers_and_animations();
    window.request_redraw();

    let mut buffer = vec![Rgb565Pixel::default(); options.width * options.height];
    let drawn = window.draw_if_needed(|renderer| {
        renderer.render(&mut buffer, options.width);
    });
    if !drawn {
        return Err(invalid("没有产生重绘：窗口未请求绘制").into());
    }

    let nonzero = buffer.iter().filter(|pixel| pixel.0 != 0).count();
    if nonzero == 0 {
        return Err(invalid("渲染帧全黑（像素全零）").into());
    }

    write_png(&options.out, &buffer, options.width, options.height)?;
    println!(
        "FRAME_WRITTEN={}x{} PATH={} NONZERO_PIXELS={}/{}",
        options.width,
        options.height,
        options.out.display(),
        nonzero,
        options.width * options.height
    );
    Ok(())
}

fn write_png(
    path: &Path,
    buffer: &[Rgb565Pixel],
    width: usize,
    height: usize,
) -> Result<(), Box<dyn Error>> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    let file = std::fs::File::create(path)?;
    let writer = io::BufWriter::new(file);
    let mut encoder = png::Encoder::new(writer, width as u32, height as u32);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut png_writer = encoder.write_header()?;

    // 软件渲染器只提供 RGB565；展开成 8 位 RGB 后写 PNG。
    let mut rgb = Vec::with_capacity(width * height * 3);
    for pixel in buffer {
        let value = pixel.0;
        let r5 = ((value >> 11) & 0x1f) as u8;
        let g6 = ((value >> 5) & 0x3f) as u8;
        let b5 = (value & 0x1f) as u8;
        rgb.push((r5 << 3) | (r5 >> 2));
        rgb.push((g6 << 2) | (g6 >> 4));
        rgb.push((b5 << 3) | (b5 >> 2));
    }

    png_writer.write_image_data(&rgb)?;
    png_writer.finish()?;
    Ok(())
}
