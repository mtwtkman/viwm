//! Client-side DMA-BUF import for the native single-GPU renderer.
//! KMS scanout buffers are already DMA-BUF-backed; this protocol avoids
//! copying client GPU buffers through wl_shm. No secondary GLES context.
use std::{
    cell::RefCell,
    collections::VecDeque,
    rc::{Rc, Weak},
};

use smithay::{
    backend::{
        allocator::{dmabuf::Dmabuf, Format},
        drm::DrmNode,
        renderer::{gles::GlesRenderer, ImportDma},
    },
    delegate_dmabuf,
    wayland::dmabuf::{
        DmabufFeedback, DmabufFeedbackBuilder, DmabufGlobal, DmabufHandler, DmabufState,
        ImportNotifier,
    },
};

use crate::ViWm;

// The scanout owns the only strong renderer reference. During VT handoff
// or output reconstruction the renderer is temporarily unavailable; defer
// bounded in-flight imports rather than retaining its seat-owned DRM FD.
const MAX_DEFERRED_IMPORTS: usize = 64;

pub(crate) struct ClientDmabuf {
    state: DmabufState,
    global: Option<DmabufGlobal>,
    renderer: Weak<RefCell<GlesRenderer>>,
    node: DrmNode,
    pending: VecDeque<(Dmabuf, ImportNotifier)>,
}

fn feedback(device: libc::dev_t, formats: Vec<Format>) -> Option<DmabufFeedback> {
    if formats.is_empty() {
        return None;
    }
    match DmabufFeedbackBuilder::new(device, formats).build() {
        Ok(feedback) => Some(feedback),
        Err(error) => {
            eprintln!("Client DMA-BUF feedback unavailable: {error}");
            None
        }
    }
}

fn import(renderer: &mut GlesRenderer, node: DrmNode, dmabuf: Dmabuf, notifier: ImportNotifier) {
    if renderer.import_dmabuf(&dmabuf, None).is_ok() {
        dmabuf.set_node(node);
        let _ = notifier.successful::<ViWm>();
    } else {
        notifier.failed();
    }
}

impl ClientDmabuf {
    fn drain_failed(&mut self) {
        for (_, notifier) in self.pending.drain(..) {
            notifier.failed();
        }
    }
}

impl Drop for ClientDmabuf {
    fn drop(&mut self) {
        self.drain_failed();
    }
}

impl ViWm {
    pub(crate) fn configure_native_dmabuf(
        &mut self,
        renderer: &Rc<RefCell<GlesRenderer>>,
        node: Option<DrmNode>,
    ) {
        let supported = node.and_then(|node| {
            if std::env::var_os("VIWM_DISABLE_DMABUF").is_some_and(|value| value == "1") {
                return None;
            }
            let formats = renderer.borrow().dmabuf_formats();
            feedback(node.dev_id(), formats.into_iter().collect()).map(|feedback| (node, feedback))
        });
        let Some((node, feedback)) = supported else {
            // No render node or usable import formats: keep the existing
            // wl_shm path and don't advertise a capability we cannot honor.
            if let Some(support) = self.client_dmabuf.as_mut() {
                if let Some(global) = support.global.take() {
                    support
                        .state
                        .disable_global::<Self>(&self.display_handle, &global);
                }
                support.renderer = Weak::new();
                support.drain_failed();
            }
            eprintln!("Native client DMA-BUF unavailable; retaining wl_shm");
            return;
        };

        let support = self.client_dmabuf.get_or_insert_with(|| {
            Box::new(ClientDmabuf {
                state: DmabufState::new(),
                global: None,
                renderer: Weak::new(),
                node,
                pending: VecDeque::new(),
            })
        });
        if let Some(global) = &support.global {
            // Retain the protocol identity across same-GPU VT/hotplug
            // recreation so existing clients remain valid.
            support.state.set_default_feedback(global, &feedback);
        } else {
            support.global = Some(
                support
                    .state
                    .create_global_with_default_feedback::<Self>(&self.display_handle, &feedback),
            );
            eprintln!("Native client DMA-BUF enabled");
        }
        support.node = node;
        support.renderer = Rc::downgrade(renderer);
        if !support.pending.is_empty() {
            let mut renderer = renderer.borrow_mut();
            for (buffer, notifier) in support.pending.drain(..) {
                import(&mut renderer, node, buffer, notifier);
            }
        }
    }
}

impl DmabufHandler for ViWm {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self
            .client_dmabuf
            .as_mut()
            .expect("DMA-BUF protocol state exists for bound clients")
            .state
    }

    fn dmabuf_imported(
        &mut self,
        _global: &DmabufGlobal,
        buffer: Dmabuf,
        notifier: ImportNotifier,
    ) {
        let support = self.client_dmabuf.as_mut().unwrap();
        if support.global.is_none() {
            notifier.failed();
        } else if let Some(renderer) = support.renderer.upgrade() {
            import(&mut renderer.borrow_mut(), support.node, buffer, notifier);
        } else if support.pending.len() < MAX_DEFERRED_IMPORTS {
            support.pending.push_back((buffer, notifier));
        } else {
            notifier.failed();
        }
    }
}

delegate_dmabuf!(ViWm);

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::backend::allocator::{Fourcc, Modifier};

    #[test]
    fn feedback_is_not_advertised_without_renderer_formats() {
        assert!(feedback(1, Vec::new()).is_none());
        assert!(feedback(
            1,
            vec![Format {
                code: Fourcc::Argb8888,
                modifier: Modifier::Linear,
            }],
        )
        .is_some());
    }
}
