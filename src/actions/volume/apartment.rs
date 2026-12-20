use anyhow::{Context, Result};
use std::marker::PhantomData;
use windows::Win32::{
    Foundation::RPC_E_CHANGED_MODE,
    System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
};

// COM 的初始化计数属于调用线程，作用域不能跨线程移动。
pub(super) struct Apartment(PhantomData<*mut ()>);

impl Apartment {
    pub fn enter() -> Result<Option<Self>> {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr == RPC_E_CHANGED_MODE {
            // 调用方已选择其他线程模型。复用其 COM 环境，退出时由调用方释放。
            return Ok(None);
        }
        hr.ok().context("初始化 Windows 音频组件失败")?;
        // S_OK 和 S_FALSE 均增加初始化计数。
        Ok(Some(Self(PhantomData)))
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::{Foundation::S_OK, System::Com::COINIT_MULTITHREADED};

    #[test]
    fn fresh_and_nested_apartments_release_only_their_own_references() {
        std::thread::spawn(|| {
            let first = Apartment::enter().unwrap().unwrap();
            let nested = Apartment::enter().unwrap().unwrap();
            drop(nested);
            assert_eq!(
                unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) },
                RPC_E_CHANGED_MODE
            );
            drop(first);
            assert_eq!(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }, S_OK);
            unsafe { CoUninitialize() };
        })
        .join()
        .unwrap();
    }

    #[test]
    fn existing_mta_stays_initialized() {
        std::thread::spawn(|| {
            assert_eq!(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }, S_OK);
            assert!(Apartment::enter().unwrap().is_none());
            assert_eq!(
                unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) },
                RPC_E_CHANGED_MODE
            );
            unsafe { CoUninitialize() };
        })
        .join()
        .unwrap();
    }
}
