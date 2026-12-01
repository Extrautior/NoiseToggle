//! Balances native COM apartment initialization on the owning thread.

use std::marker::PhantomData;
use std::rc::Rc;

use windows::Win32::System::Com::{COINIT, CoInitializeEx, CoUninitialize};

pub struct ComApartment {
    thread: PhantomData<Rc<()>>,
}

impl ComApartment {
    pub fn initialize(model: COINIT) -> windows::core::Result<Self> {
        unsafe { CoInitializeEx(None, model).ok()? };
        Ok(Self {
            thread: PhantomData,
        })
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}
