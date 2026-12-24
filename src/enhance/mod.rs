pub mod hot_corner;
pub mod wheel_edge;
pub mod window_enhance;

use windows::Win32::UI::WindowsAndMessaging::WM_APP;

pub const WHEEL_EDGE_EVENT: u32 = WM_APP + 19;
pub const WINDOW_ENHANCE_EVENT: u32 = WM_APP + 20;
pub const HOT_CORNER_MOVE: u32 = WM_APP + 27;
pub const HOT_CORNER_TIMER: usize = 15;
