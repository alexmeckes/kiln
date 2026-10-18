//! Device admission crosses an asynchronous boundary without borrowing the renderer.
//! Browser promises start immediately; native callers must await the returned future.
use std::future::Future;

#[cfg(target_arch = "wasm32")]
pub type RenderError = wasm_bindgen::JsValue;
#[cfg(not(target_arch = "wasm32"))]
pub type RenderError = String;

#[cfg(target_arch = "wasm32")]
pub type Admission = js_sys::Promise;
/// A detached GPU admission. Metadata is returned for material programs; target
/// preparation returns `None`. Dropping it cancels its resource reservation.
#[cfg(not(target_arch = "wasm32"))]
pub type Admission = std::pin::Pin<Box<dyn Future<Output = Result<Option<String>, RenderError>>>>;

pub(crate) fn admission(
    future: impl Future<Output = Result<Option<String>, RenderError>> + 'static,
) -> Admission {
    #[cfg(target_arch = "wasm32")]
    {
        wasm_bindgen_futures::future_to_promise(async move {
            future.await.map(|value| {
                value.map_or(wasm_bindgen::JsValue::UNDEFINED, |text| {
                    wasm_bindgen::JsValue::from_str(&text)
                })
            })
        })
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        Box::pin(future)
    }
}

pub(crate) fn ready(value: Option<String>) -> Admission {
    admission(async move { Ok(value) })
}

pub(crate) fn log_error(message: &str) {
    #[cfg(target_arch = "wasm32")]
    web_sys::console::error_1(&wasm_bindgen::JsValue::from_str(message));
    #[cfg(not(target_arch = "wasm32"))]
    eprintln!("{message}");
}

/// Reclaims a staged reservation even when a native host drops an unpolled future.
pub(crate) struct Reservation(Option<Box<dyn FnOnce()>>);
impl Reservation {
    pub fn new(cancel: impl FnOnce() + 'static) -> Self {
        Self(Some(Box::new(cancel)))
    }
    pub fn disarm(&mut self) {
        self.0 = None;
    }
}
impl Drop for Reservation {
    fn drop(&mut self) {
        if let Some(cancel) = self.0.take() {
            cancel();
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::{Reservation, admission};
    use std::{cell::Cell, rc::Rc};

    #[test]
    fn dropping_unpolled_admission_releases_staged_budget() {
        let reserved = Rc::new(Cell::new(64));
        let cleanup = reserved.clone();
        let mut reservation = Reservation::new(move || cleanup.set(0));
        let future = admission(async move {
            std::future::pending::<()>().await;
            reservation.disarm();
            Ok(None)
        });
        assert_eq!(reserved.get(), 64);
        drop(future);
        assert_eq!(reserved.get(), 0);
    }
}
