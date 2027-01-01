//! Keeps the page from asking anyone but Nova, with WebKit's own request filter.
//!
//! The `webkit2gtk` crate has no safe form of the filter store, so this calls the library directly.

use std::ffi::{c_char, CStr, CString};
use std::path::Path;
use std::ptr::null_mut;

use gtk::glib::ffi::{g_bytes_new, g_bytes_unref, g_error_free, gpointer};
use gtk::glib::gobject_ffi::{g_object_unref, GObject};
use gtk::glib::translate::ToGlibPtr;
use webkit2gtk::{ffi, WebView, WebViewExt};

type Done = Box<dyn FnOnce(Result<(), String>)>;

struct Waiting {
    view: WebView,
    done: Done,
}

/// `rules` is a WebKit content rule list. `done` runs on the main thread when the filter works or failed.
pub fn add(view: &WebView, folder: &Path, rules: &str, done: impl FnOnce(Result<(), String>) + 'static) {
    let Ok(folder) = CString::new(folder.to_string_lossy().as_bytes()) else {
        return done(Err("The folder name is not usable".into()));
    };
    let waiting = Box::new(Waiting { view: view.clone(), done: Box::new(done) });
    // SAFETY: WebKit copies the path and holds its own references to the bytes and, until `saved`
    // runs, to the store. `saved` runs once and takes the box back. All of this is on the main thread.
    unsafe {
        let store = ffi::webkit_user_content_filter_store_new(folder.as_ptr());
        let bytes = g_bytes_new(rules.as_ptr().cast(), rules.len());
        ffi::webkit_user_content_filter_store_save(store, c"nova".as_ptr(), bytes, null_mut(), Some(saved), Box::into_raw(waiting).cast());
        g_bytes_unref(bytes);
        g_object_unref(store.cast());
    }
}

unsafe extern "C" fn saved(store: *mut GObject, result: *mut gtk::gio::ffi::GAsyncResult, data: gpointer) {
    let Waiting { view, done } = *Box::from_raw(data.cast::<Waiting>());
    let mut error = null_mut();
    let filter = ffi::webkit_user_content_filter_store_save_finish(store.cast(), result, &mut error);
    if filter.is_null() {
        let mut why = "unknown".to_string();
        if !error.is_null() {
            why = CStr::from_ptr((*error).message as *const c_char).to_string_lossy().into_owned();
            g_error_free(error);
        }
        return done(Err(why));
    }
    let outcome = match view.user_content_manager() {
        Some(manager) => {
            ffi::webkit_user_content_manager_add_filter(manager.to_glib_none().0, filter);
            Ok(())
        }
        None => Err("The view has no content manager".into()),
    };
    ffi::webkit_user_content_filter_unref(filter);
    done(outcome);
}
