//! 实验性 Windows 后端：WNF 只唤醒工作线程，内容来自指定 AUMID 的 WinRT 快照。
use super::{Items, Toast, snapshot};
use std::{
    collections::BTreeMap,
    ffi::c_void,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc::SyncSender,
    },
};
use windows::{
    UI::Notifications::{
        Management::{UserNotificationListener, UserNotificationListenerAccessStatus},
        ToastNotificationManager,
    },
    Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress},
    core::{HSTRING, s, w},
};

// 普通 EXE 在无包身份时可能无法注册 NotificationChanged。按需解析，缺少导出不影响宿主启动。
const WNF_SHEL_NOTIFICATIONS: u64 = 0x0D83063EA3BC1035;
type Proc = unsafe extern "system" fn() -> isize;
type Callback = extern "system" fn(u64, u32, *const c_void, usize, *const c_void, u32) -> i32;
type Subscribe = unsafe extern "system" fn(
    *mut *mut c_void,
    u64,
    u32,
    Callback,
    usize,
    *const c_void,
    u32,
    u32,
) -> i32;
type Unsubscribe = unsafe extern "system" fn(*mut c_void) -> i32;

// 回调上下文只传编号，不传 Rust 指针。即使注销失败或回调迟到也不能触及已释放的工作线程。
static WAKES: Mutex<BTreeMap<usize, SyncSender<()>>> = Mutex::new(BTreeMap::new());

extern "system" fn changed(
    _: u64,
    _: u32,
    _: *const c_void,
    id: usize,
    _: *const c_void,
    _: u32,
) -> i32 {
    if let Ok(wakes) = WAKES.lock()
        && let Some(tx) = wakes.get(&id)
    {
        let _ = tx.try_send(());
    }
    0
}

pub(super) struct Signal {
    id: usize,
    token: *mut c_void,
    unsubscribe: Unsubscribe,
}

pub(super) fn listen(tx: SyncSender<()>) -> Option<Signal> {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    // SAFETY: ntdll 常驻；按 Windows x64 ABI 同时解析配对导出，回调是进程期函数。
    let (subscribe, unsubscribe) = unsafe {
        let dll = GetModuleHandleW(w!("ntdll.dll")).ok()?;
        let start = GetProcAddress(dll, s!("RtlSubscribeWnfStateChangeNotification"))?;
        let stop = GetProcAddress(dll, s!("RtlUnsubscribeWnfStateChangeNotification"))?;
        (
            std::mem::transmute::<Proc, Subscribe>(start),
            std::mem::transmute::<Proc, Unsubscribe>(stop),
        )
    };
    let mut token = std::ptr::null_mut();
    WAKES.lock().expect("通知信号").insert(id, tx);
    // SAFETY: 输出指针有效，回调只按编号查找发送端，不读取系统传入的缓冲区。
    if unsafe {
        subscribe(
            &mut token,
            WNF_SHEL_NOTIFICATIONS,
            0,
            changed,
            id,
            std::ptr::null(),
            0,
            0,
        )
    } != 0
    {
        WAKES.lock().expect("通知信号").remove(&id);
        return None;
    }
    Some(Signal {
        id,
        token,
        unsubscribe,
    })
}

impl Drop for Signal {
    fn drop(&mut self) {
        WAKES.lock().expect("通知信号").remove(&self.id);
        // SAFETY: 只注销本实例成功注册的令牌，不持有回调所需的锁。
        unsafe { (self.unsubscribe)(self.token) };
    }
}

fn history(source: &str) -> windows::core::Result<Vec<Toast>> {
    let history = ToastNotificationManager::History()?.GetHistoryWithId(&HSTRING::from(source))?;
    let mut rows = Vec::new();
    for i in 0..history.Size()? {
        let toast = history.GetAt(i)?;
        let nodes = toast
            .Content()?
            .GetElementsByTagName(&HSTRING::from("text"))?;
        let mut texts = Vec::new();
        for j in 0..nodes.Length()? {
            texts.push(nodes.Item(j)?.InnerText()?.to_string_lossy());
        }
        rows.push(Toast {
            source: source.into(),
            group: toast.Group()?.to_string_lossy(),
            tag: toast.Tag()?.to_string_lossy(),
            texts,
        });
    }
    Ok(rows)
}

pub(super) fn read(source: &str) -> Result<Items, &'static str> {
    let listener = UserNotificationListener::Current().map_err(|_| "unavailable")?;
    let allowed = || match listener.GetAccessStatus() {
        Ok(UserNotificationListenerAccessStatus::Allowed) => Ok(()),
        Ok(_) => Err("denied"),
        Err(_) => Err("unavailable"),
    };
    allowed()?;
    let rows = history(source);
    // 读取失败也复核：若用户刚撤销系统权限，其他来源的待发内容也应清空。
    allowed()?;
    rows.map(snapshot).map_err(|_| "unavailable")
}
