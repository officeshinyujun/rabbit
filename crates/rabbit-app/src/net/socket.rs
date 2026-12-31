//! The WebSocket under [`super::client`]: a sender plus `ewebsock`'s event
//! queue. Natively `ewebsock` runs the socket on a thread and the token goes in
//! the `Authorization` header. A browser cannot set headers on a WebSocket, so
//! there the token is offered as a subprotocol (`bearer.<token>`, beside
//! `rabbit`, which the server selects); `ewebsock` cannot do that on the web.

use ewebsock::WsReceiver;

use super::Endpoint;

#[cfg(not(target_arch = "wasm32"))]
pub use native::{Sender, connect};
#[cfg(target_arch = "wasm32")]
pub use web::{Sender, connect};

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use ewebsock::{Options, WsMessage, WsSender};

    use super::*;

    const MAX_FRAME: usize = 4 * 1024 * 1024;

    pub struct Sender(WsSender);

    impl Sender {
        pub fn send(&mut self, text: String) {
            self.0.send(WsMessage::Text(text));
        }
    }

    /// `wake` is called from the socket thread on every event.
    pub fn connect(
        endpoint: &Endpoint,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<(Sender, WsReceiver), String> {
        let mut options = Options {
            max_incoming_frame_size: MAX_FRAME,
            ..Options::default()
        };
        if let Some(token) = &endpoint.token {
            options
                .additional_headers
                .push(("Authorization".into(), format!("Bearer {token}")));
        }
        let (tx, rx) = ewebsock::connect_with_wakeup(&endpoint.url, options, wake)?;
        Ok((Sender(tx), rx))
    }
}

#[cfg(target_arch = "wasm32")]
mod web {
    use std::rc::Rc;

    use ewebsock::{WsEvent, WsMessage};
    use wasm_bindgen::prelude::*;
    use web_sys::{MessageEvent, WebSocket};

    use super::*;

    /// The protocol the server selects.
    const PROTOCOL: &str = "rabbit";

    /// Owns the socket and its callbacks: dropping it closes the socket.
    pub struct Sender {
        socket: WebSocket,
        _on_open: Closure<dyn FnMut()>,
        _on_message: Closure<dyn FnMut(MessageEvent)>,
        _on_error: Closure<dyn FnMut()>,
        _on_close: Closure<dyn FnMut()>,
    }

    impl Sender {
        pub fn send(&mut self, text: String) {
            // Fails only on a closing socket; its close event follows.
            let _ = self.socket.send_with_str(&text);
        }
    }

    impl Drop for Sender {
        fn drop(&mut self) {
            self.socket.set_onopen(None);
            self.socket.set_onmessage(None);
            self.socket.set_onerror(None);
            self.socket.set_onclose(None);
            let _ = self.socket.close();
        }
    }

    pub fn connect(
        endpoint: &Endpoint,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<(Sender, WsReceiver), String> {
        let protocols = js_sys::Array::new();
        protocols.push(&PROTOCOL.into());
        if let Some(token) = &endpoint.token {
            protocols.push(&format!("bearer.{token}").into());
        }
        let socket = WebSocket::new_with_str_sequence(&endpoint.url, &protocols)
            .map_err(|_| "이 주소로는 연결할 수 없어요".to_owned())?;
        let (receiver, handler) = WsReceiver::new_with_callback(wake);
        let handler = Rc::new(handler);
        let emit = |event: fn() -> WsEvent| {
            let handler = handler.clone();
            Closure::<dyn FnMut()>::new(move || {
                let _ = handler(event());
            })
        };
        let on_open = emit(|| WsEvent::Opened);
        // The browser says nothing about why.
        let on_error = emit(|| WsEvent::Error("서버에 닿지 않아요".into()));
        let on_close = emit(|| WsEvent::Closed);
        let on_message = {
            let handler = handler.clone();
            Closure::<dyn FnMut(MessageEvent)>::new(move |message: MessageEvent| {
                // The protocol is text frames only.
                if let Some(text) = message.data().as_string() {
                    let _ = handler(WsEvent::Message(WsMessage::Text(text)));
                }
            })
        };
        socket.set_onopen(Some(on_open.as_ref().unchecked_ref()));
        socket.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
        socket.set_onerror(Some(on_error.as_ref().unchecked_ref()));
        socket.set_onclose(Some(on_close.as_ref().unchecked_ref()));
        let sender = Sender {
            socket,
            _on_open: on_open,
            _on_message: on_message,
            _on_error: on_error,
            _on_close: on_close,
        };
        Ok((sender, receiver))
    }
}
