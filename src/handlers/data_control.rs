//! Provide wl-clipboard's non-focus-stealing selection path. Like Sway,
//! data-control allows local Wayland clients to use the desktop clipboard
//! without a mapped window. It is not exposed to the private IME connection.
//! Reject new devices and selection changes while the desktop is hidden.
use smithay::{
    reexports::{
        wayland_protocols_wlr::data_control::v1::server::{
            zwlr_data_control_device_v1::{self, ZwlrDataControlDeviceV1},
            zwlr_data_control_manager_v1::{self, ZwlrDataControlManagerV1},
            zwlr_data_control_source_v1::ZwlrDataControlSourceV1,
        },
        wayland_server::{Client, DataInit, Dispatch, DisplayHandle},
    },
    wayland::selection::wlr_data_control::{
        DataControlDeviceUserData, DataControlHandler, DataControlManagerGlobalData,
        DataControlManagerUserData, DataControlSourceUserData, DataControlState,
    },
};

use crate::ViWm;

impl DataControlHandler for ViWm {
    fn data_control_state(&self) -> &DataControlState {
        &self.data_control_state
    }
}

smithay::reexports::wayland_server::delegate_global_dispatch!(ViWm: [ZwlrDataControlManagerV1: DataControlManagerGlobalData] => DataControlState);
smithay::reexports::wayland_server::delegate_dispatch!(ViWm: [ZwlrDataControlSourceV1: DataControlSourceUserData] => DataControlState);

impl Dispatch<ZwlrDataControlManagerV1, DataControlManagerUserData> for ViWm {
    fn request(
        state: &mut Self,
        client: &Client,
        resource: &ZwlrDataControlManagerV1,
        request: zwlr_data_control_manager_v1::Request,
        data: &DataControlManagerUserData,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if state.desktop_hidden {
            if let zwlr_data_control_manager_v1::Request::GetDataDevice { id, .. } = request {
                data_init.post_error(id, 0u32, "Clipboard devices are unavailable while locked");
                return;
            }
        }
        <DataControlState as Dispatch<_, _, Self>>::request(
            state, client, resource, request, data, display, data_init,
        );
    }
}

impl Dispatch<ZwlrDataControlDeviceV1, DataControlDeviceUserData> for ViWm {
    fn request(
        state: &mut Self,
        client: &Client,
        resource: &ZwlrDataControlDeviceV1,
        request: zwlr_data_control_device_v1::Request,
        data: &DataControlDeviceUserData,
        display: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if state.desktop_hidden {
            match &request {
                zwlr_data_control_device_v1::Request::SetSelection { source, .. }
                | zwlr_data_control_device_v1::Request::SetPrimarySelection { source, .. } => {
                    if let Some(source) = source {
                        source.cancelled();
                    }
                    return;
                }
                _ => {}
            }
        }
        <DataControlState as Dispatch<_, _, Self>>::request(
            state, client, resource, request, data, display, data_init,
        );
    }
}
