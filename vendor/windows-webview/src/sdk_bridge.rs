//! Additional WebView2 interfaces from Microsoft.Web.WebView2 1.0.2849.39, WebView2.h.
#![allow(non_snake_case, non_camel_case_types)]

use super::*;
use crate::owner::OwnerThread;
use core::ffi::c_void;
use std::cell::RefCell;

macro_rules! event_handler {
    ($handler:ident, $vtbl:ident, $imp:ident, $iid:literal, $args:ty) => {
        windows_core::imp::define_interface!($handler, $vtbl, $iid);
        windows_core::imp::interface_hierarchy!($handler, IUnknown);
        impl RuntimeName for $handler {}
        pub trait $imp: IUnknownImpl {
            fn invoke(&self, args: Option<&$args>) -> HRESULT;
        }
        #[repr(C)]
        pub struct $vtbl {
            base: IUnknown_Vtbl,
            invoke: unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void) -> HRESULT,
        }
        impl $vtbl {
            const fn new<Identity: $imp, const OFFSET: isize>() -> Self {
                unsafe extern "system" fn invoke<Identity: $imp, const OFFSET: isize>(
                    this: *mut c_void,
                    _sender: *mut c_void,
                    args: *mut c_void,
                ) -> HRESULT {
                    unsafe {
                        let this = &*(this.cast::<*const ()>().offset(OFFSET).cast::<Identity>());
                        this.invoke(<$args>::from_raw_borrowed(&args))
                    }
                }
                Self {
                    base: IUnknown_Vtbl::new::<Identity, OFFSET>(),
                    invoke: invoke::<Identity, OFFSET>,
                }
            }
            fn matches(iid: &GUID) -> bool {
                iid == &<$handler>::IID
            }
        }
    };
}

windows_core::imp::define_interface!(SourceArgs, SourceArgsVtbl, 0x31e0e545_1dba_4266_8914_f63848a1f7d7);
#[repr(C)]
pub struct SourceArgsVtbl {
    base: IUnknown_Vtbl,
    is_new_document: unsafe extern "system" fn(*mut c_void, *mut BOOL) -> HRESULT,
}

windows_core::imp::define_interface!(ResponseArgs, ResponseArgsVtbl, 0xd1db483d_6796_4b8b_80fc_13712bb716f4);
#[repr(C)]
pub struct ResponseArgsVtbl {
    base: IUnknown_Vtbl,
    request: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
    response: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT,
}

windows_core::imp::define_interface!(ResponseView, ResponseViewVtbl, 0x79701053_7759_4162_8f7d_f1b3f084928d);
#[repr(C)]
pub struct ResponseViewVtbl {
    base: IUnknown_Vtbl,
    headers: usize,
    status_code: unsafe extern "system" fn(*mut c_void, *mut i32) -> HRESULT,
    reason_phrase: usize,
    get_content: usize,
}

event_handler!(HistoryHandler, HistoryHandlerVtbl, HistoryHandler_Impl, 0xc79a420c_efd9_4058_9295_3e8b4bcab645, IUnknown);
event_handler!(SourceHandler, SourceHandlerVtbl, SourceHandler_Impl, 0x3c067f9f_5388_4772_8b48_79f7ef1ab37c, SourceArgs);
event_handler!(ResourceHandler, ResourceHandlerVtbl, ResourceHandler_Impl, 0x7de9898a_24f5_40c3_a2de_d4f458e69828, ResponseArgs);

#[implement(HistoryHandler, Agile = false)]
struct HistoryChanged(OwnerThread<RefCell<Box<dyn FnMut()>>>);

impl HistoryHandler_Impl for HistoryChanged_Impl {
    fn invoke(&self, _: Option<&IUnknown>) -> HRESULT {
        self.0.invoke(|handler| {
            (*handler.borrow_mut())();
            HRESULT(0)
        })
    }
}

#[implement(SourceHandler, Agile = false)]
struct SourceChanged(OwnerThread<RefCell<Box<dyn FnMut()>>>);

impl SourceHandler_Impl for SourceChanged_Impl {
    fn invoke(&self, _: Option<&SourceArgs>) -> HRESULT {
        self.0.invoke(|handler| {
            (*handler.borrow_mut())();
            HRESULT(0)
        })
    }
}

#[implement(ResourceHandler, Agile = false)]
struct ResponseReceived(OwnerThread<RefCell<Box<dyn FnMut(WebResourceRequest, i32)>>>);

impl ResourceHandler_Impl for ResponseReceived_Impl {
    fn invoke(&self, args: Option<&ResponseArgs>) -> HRESULT {
        self.0.invoke(|handler| {
            let Some(args) = args else { return E_INVALIDARG };
            let outcome: Result<()> = (|| {
                let args_raw = args.as_raw();
                let mut request = core::ptr::null_mut();
                let mut response = core::ptr::null_mut();
                let request: ICoreWebView2WebResourceRequest = unsafe {
                    (args.vtable().request)(args_raw, &mut request).ok()?;
                    imp::from_abi(request)?
                };
                let response: ResponseView = unsafe {
                    (args.vtable().response)(args_raw, &mut response).ok()?;
                    imp::from_abi(response)?
                };
                let mut status = 0;
                unsafe { (response.vtable().status_code)(response.as_raw(), &mut status).ok()? };
                (*handler.borrow_mut())(WebResourceRequest(request), status);
                Ok(())
            })();
            outcome.into()
        })
    }
}

macro_rules! subscribe {
    ($source:expr, $handler:expr, $add:ident, $remove:ident) => {{
        let source = $source;
        let handler = $handler;
        let mut token = EventRegistrationToken::default();
        unsafe { (source.vtable().$add)(source.as_raw(), handler.as_raw(), &mut token).ok()? };
        Ok(EventRegistration::new(move || {
            let _ = unsafe { (source.vtable().$remove)(source.as_raw(), token) };
        }))
    }};
}

impl WebView {
    /// Reports whether the browser can navigate back. Returns `false` on error.
    pub fn can_go_back(&self) -> bool {
        let mut available = BOOL::default();
        let result = unsafe { (self.0.vtable().CanGoBack)(self.0.as_raw(), &mut available) };
        result.is_ok() && available.as_bool()
    }

    /// Reports whether the browser can navigate forward. Returns `false` on error.
    pub fn can_go_forward(&self) -> bool {
        let mut available = BOOL::default();
        let result = unsafe { (self.0.vtable().CanGoForward)(self.0.as_raw(), &mut available) };
        result.is_ok() && available.as_bool()
    }

    /// Subscribes to changes in the browser's navigation history.
    pub fn on_history_changed<F: FnMut() + 'static>(&self, handler: F) -> Result<EventRegistration> {
        let handler: Box<dyn FnMut()> = Box::new(handler);
        subscribe!(self.0.clone(), HistoryHandler::from(HistoryChanged(OwnerThread::new(RefCell::new(handler))?)), add_HistoryChanged, remove_HistoryChanged)
    }

    /// Subscribes to changes to the top-level document URI, including same-document changes.
    pub fn on_source_changed<F: FnMut() + 'static>(&self, handler: F) -> Result<EventRegistration> {
        let handler: Box<dyn FnMut()> = Box::new(handler);
        subscribe!(self.0.clone(), SourceHandler::from(SourceChanged(OwnerThread::new(RefCell::new(handler))?)), add_SourceChanged, remove_SourceChanged)
    }

    /// Observes the actual resource request and the response's status code.
    /// WebView2 does not guarantee that this event runs before other events for the resource.
    pub fn on_web_resource_response_received<F: FnMut(WebResourceRequest, i32) + 'static>(
        &self,
        handler: F,
    ) -> Result<EventRegistration> {
        let handler: Box<dyn FnMut(WebResourceRequest, i32)> = Box::new(handler);
        subscribe!(self.0.cast::<ICoreWebView2_2>()?, ResourceHandler::from(ResponseReceived(OwnerThread::new(RefCell::new(handler))?)), add_WebResourceResponseReceived, remove_WebResourceResponseReceived)
    }
}
