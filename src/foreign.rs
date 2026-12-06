//! `xdg-foreign`: clients export their toplevels as handles, which other clients
//! import to make their own toplevels dialogs of them (`set_parent_of`), as portal
//! dialogs do with the `wayland:<handle>` parent window of a portal request.
//!
//! Both versions: GTK 3 only speaks `zxdg_foreign_v1`, GTK 4 and Qt prefer
//! `zxdg_foreign_v2`. Both share one table of handles, so a handle exported with
//! one version can be imported with the other. Smithay has only v2, without a way
//! to look a handle up, so this is a module of its own.

use std::collections::HashMap;

use smithay::{
    reexports::{
        wayland_protocols::xdg::foreign::{zv1::server as v1, zv2::server as v2},
        wayland_server::{
            Client, DataInit, DisplayHandle, New, Resource, backend::ClientId,
            protocol::wl_surface::WlSurface,
        },
    },
    wayland::{
        Dispatch2, GlobalDispatch2,
        compositor::{get_role, with_states},
        shell::{
            is_valid_parent,
            xdg::{XDG_TOPLEVEL_ROLE, XdgToplevelSurfaceData},
        },
    },
};

use crate::{Tessera, WindowId};

/// The exported toplevels, by handle.
#[derive(Debug, Default)]
pub(crate) struct Foreign {
    exported: HashMap<String, Exported>,
}

#[derive(Debug)]
struct Exported {
    surface: WlSurface,
    /// The `xdg_imported` objects for the handle, told when it goes away.
    imports: Vec<Imported>,
    /// Toplevels made dialogs of the surface, with the import that did it.
    children: Vec<(WlSurface, Imported)>,
}

/// An `xdg_imported`, of either version.
#[derive(Debug, Clone, PartialEq)]
enum Imported {
    V1(v1::zxdg_imported_v1::ZxdgImportedV1),
    V2(v2::zxdg_imported_v2::ZxdgImportedV2),
}

impl Imported {
    fn destroyed(&self) {
        match self {
            Self::V1(imported) => imported.destroyed(),
            Self::V2(imported) => imported.destroyed(),
        }
    }
}

/// Creates the exporter and importer globals of both versions.
pub(crate) fn init(dh: &DisplayHandle) {
    dh.create_global::<Tessera, v1::zxdg_exporter_v1::ZxdgExporterV1, _>(1, ForeignGlobal);
    dh.create_global::<Tessera, v1::zxdg_importer_v1::ZxdgImporterV1, _>(1, ForeignGlobal);
    dh.create_global::<Tessera, v2::zxdg_exporter_v2::ZxdgExporterV2, _>(1, ForeignGlobal);
    dh.create_global::<Tessera, v2::zxdg_importer_v2::ZxdgImporterV2, _>(1, ForeignGlobal);
}

impl Tessera {
    /// The window a client exported as `handle` with `xdg-foreign`, as in a portal
    /// request's `wayland:<handle>` parent window. `None` if the handle isn't
    /// exported now, or its surface isn't part of a window.
    pub fn exported_window(&self, handle: &str) -> Option<WindowId> {
        let exported = self.foreign.exported.get(handle)?;
        self.window_of_surface(&exported.surface)
    }

    /// Revokes the handles of a toplevel that is going away.
    pub(crate) fn unexport_surface(&mut self, surface: &WlSurface) {
        let handles: Vec<String> = (self.foreign.exported.iter())
            .filter(|(_, exported)| &exported.surface == surface)
            .map(|(handle, _)| handle.clone())
            .collect();
        for handle in handles {
            self.unexport(&handle);
        }
    }

    fn export(&mut self, surface: WlSurface) -> String {
        let handle = new_handle();
        self.foreign.exported.insert(
            handle.clone(),
            Exported {
                surface,
                imports: Vec::new(),
                children: Vec::new(),
            },
        );
        handle
    }

    /// Revokes a handle: its imports are told, and the dialogs made with them lose
    /// their parent.
    fn unexport(&mut self, handle: &str) {
        let Some(exported) = self.foreign.exported.remove(handle) else {
            return;
        };
        for imported in &exported.imports {
            imported.destroyed();
        }
        for (child, _) in &exported.children {
            unset_parent(child, &exported.surface);
        }
    }

    fn import(&mut self, handle: &str, imported: Imported) {
        match self.foreign.exported.get_mut(handle) {
            Some(exported) => exported.imports.push(imported),
            // An unknown handle is answered at once, as the protocol says
            None => imported.destroyed(),
        }
    }

    /// Makes `child` a dialog of the surface exported as `handle`. Returns false if
    /// that isn't a valid parent for it.
    fn set_parent_of(&mut self, handle: &str, imported: &Imported, child: WlSurface) -> bool {
        let Some(exported) = self.foreign.exported.get_mut(handle) else {
            // The handle was revoked, so the import is inert
            return true;
        };
        let parent = exported.surface.clone();
        if get_role(&child) != Some(XDG_TOPLEVEL_ROLE) || !is_valid_parent(&child, &parent) {
            return false;
        }
        with_states(&child, |states| {
            let data = states.data_map.get::<XdgToplevelSurfaceData>().unwrap();
            data.lock().unwrap().parent = Some(parent);
        });
        exported.children.retain(|(c, _)| c != &child);
        exported.children.push((child, imported.clone()));
        true
    }

    /// Undoes what an import did, when it is destroyed.
    fn drop_import(&mut self, handle: &str, imported: &Imported) {
        let Some(exported) = self.foreign.exported.get_mut(handle) else {
            return;
        };
        exported.imports.retain(|i| i != imported);
        let parent = exported.surface.clone();
        exported.children.retain(|(child, by)| {
            if by != imported {
                return true;
            }
            unset_parent(child, &parent);
            false
        });
    }
}

/// Removes `parent` as the parent of `child`, unless the child has another one now.
fn unset_parent(child: &WlSurface, parent: &WlSurface) {
    if !child.is_alive() {
        return;
    }
    with_states(child, |states| {
        if let Some(data) = states.data_map.get::<XdgToplevelSurfaceData>() {
            let mut data = data.lock().unwrap();
            if data.parent.as_ref() == Some(parent) {
                data.parent = None;
            }
        }
    });
}

/// A new handle: 128 random bits in hex, so that clients can't guess other clients'
/// handles.
fn new_handle() -> String {
    let mut bytes = [0u8; 16];
    // SAFETY: the buffer is valid for its length
    let len = unsafe { libc::getrandom(bytes.as_mut_ptr().cast(), bytes.len(), 0) };
    assert_eq!(len, bytes.len() as isize, "getrandom failed");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The user data of the globals and of the exporters and importers.
#[derive(Debug)]
pub(crate) struct ForeignGlobal;

/// The user data of an `xdg_exported` or `xdg_imported`: its handle.
#[derive(Debug)]
pub(crate) struct Handle(String);

/// Implements binding a global, which only creates the object.
macro_rules! bind_global {
    ($interface:ty) => {
        impl GlobalDispatch2<$interface, Tessera> for ForeignGlobal {
            fn bind(
                &self,
                _: &mut Tessera,
                _: &DisplayHandle,
                _: &Client,
                resource: New<$interface>,
                data_init: &mut DataInit<'_, Tessera>,
            ) {
                data_init.init(resource, ForeignGlobal);
            }
        }
    };
}

bind_global!(v1::zxdg_exporter_v1::ZxdgExporterV1);
bind_global!(v1::zxdg_importer_v1::ZxdgImporterV1);
bind_global!(v2::zxdg_exporter_v2::ZxdgExporterV2);
bind_global!(v2::zxdg_importer_v2::ZxdgImporterV2);

impl Dispatch2<v1::zxdg_exporter_v1::ZxdgExporterV1, Tessera> for ForeignGlobal {
    fn request(
        &self,
        state: &mut Tessera,
        _: &Client,
        _: &v1::zxdg_exporter_v1::ZxdgExporterV1,
        request: v1::zxdg_exporter_v1::Request,
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, Tessera>,
    ) {
        if let v1::zxdg_exporter_v1::Request::Export { id, surface } = request {
            // v1 has no error for surfaces that aren't toplevels; importers can't
            // make anything a dialog of them
            let handle = state.export(surface);
            let exported = data_init.init(id, Handle(handle.clone()));
            exported.handle(handle);
        }
    }
}

impl Dispatch2<v2::zxdg_exporter_v2::ZxdgExporterV2, Tessera> for ForeignGlobal {
    fn request(
        &self,
        state: &mut Tessera,
        _: &Client,
        exporter: &v2::zxdg_exporter_v2::ZxdgExporterV2,
        request: v2::zxdg_exporter_v2::Request,
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, Tessera>,
    ) {
        if let v2::zxdg_exporter_v2::Request::ExportToplevel { id, surface } = request {
            if get_role(&surface) != Some(XDG_TOPLEVEL_ROLE) {
                exporter.post_error(
                    v2::zxdg_exporter_v2::Error::InvalidSurface,
                    "the surface isn't an xdg_toplevel",
                );
                return;
            }
            let handle = state.export(surface);
            let exported = data_init.init(id, Handle(handle.clone()));
            exported.handle(handle);
        }
    }
}

impl Dispatch2<v1::zxdg_exported_v1::ZxdgExportedV1, Tessera> for Handle {
    fn request(
        &self,
        _: &mut Tessera,
        _: &Client,
        _: &v1::zxdg_exported_v1::ZxdgExportedV1,
        _: v1::zxdg_exported_v1::Request,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Tessera>,
    ) {
    }

    fn destroyed(
        &self,
        state: &mut Tessera,
        _: ClientId,
        _: &v1::zxdg_exported_v1::ZxdgExportedV1,
    ) {
        state.unexport(&self.0);
    }
}

impl Dispatch2<v2::zxdg_exported_v2::ZxdgExportedV2, Tessera> for Handle {
    fn request(
        &self,
        _: &mut Tessera,
        _: &Client,
        _: &v2::zxdg_exported_v2::ZxdgExportedV2,
        _: v2::zxdg_exported_v2::Request,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Tessera>,
    ) {
    }

    fn destroyed(
        &self,
        state: &mut Tessera,
        _: ClientId,
        _: &v2::zxdg_exported_v2::ZxdgExportedV2,
    ) {
        state.unexport(&self.0);
    }
}

impl Dispatch2<v1::zxdg_importer_v1::ZxdgImporterV1, Tessera> for ForeignGlobal {
    fn request(
        &self,
        state: &mut Tessera,
        _: &Client,
        _: &v1::zxdg_importer_v1::ZxdgImporterV1,
        request: v1::zxdg_importer_v1::Request,
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, Tessera>,
    ) {
        if let v1::zxdg_importer_v1::Request::Import { id, handle } = request {
            let imported = data_init.init(id, Handle(handle.clone()));
            state.import(&handle, Imported::V1(imported));
        }
    }
}

impl Dispatch2<v2::zxdg_importer_v2::ZxdgImporterV2, Tessera> for ForeignGlobal {
    fn request(
        &self,
        state: &mut Tessera,
        _: &Client,
        _: &v2::zxdg_importer_v2::ZxdgImporterV2,
        request: v2::zxdg_importer_v2::Request,
        _: &DisplayHandle,
        data_init: &mut DataInit<'_, Tessera>,
    ) {
        if let v2::zxdg_importer_v2::Request::ImportToplevel { id, handle } = request {
            let imported = data_init.init(id, Handle(handle.clone()));
            state.import(&handle, Imported::V2(imported));
        }
    }
}

impl Dispatch2<v1::zxdg_imported_v1::ZxdgImportedV1, Tessera> for Handle {
    fn request(
        &self,
        state: &mut Tessera,
        _: &Client,
        imported: &v1::zxdg_imported_v1::ZxdgImportedV1,
        request: v1::zxdg_imported_v1::Request,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Tessera>,
    ) {
        if let v1::zxdg_imported_v1::Request::SetParentOf { surface } = request {
            // v1 has no error for invalid children; they are ignored
            state.set_parent_of(&self.0, &Imported::V1(imported.clone()), surface);
        }
    }

    fn destroyed(
        &self,
        state: &mut Tessera,
        _: ClientId,
        imported: &v1::zxdg_imported_v1::ZxdgImportedV1,
    ) {
        state.drop_import(&self.0, &Imported::V1(imported.clone()));
    }
}

impl Dispatch2<v2::zxdg_imported_v2::ZxdgImportedV2, Tessera> for Handle {
    fn request(
        &self,
        state: &mut Tessera,
        _: &Client,
        imported: &v2::zxdg_imported_v2::ZxdgImportedV2,
        request: v2::zxdg_imported_v2::Request,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Tessera>,
    ) {
        if let v2::zxdg_imported_v2::Request::SetParentOf { surface } = request
            && !state.set_parent_of(&self.0, &Imported::V2(imported.clone()), surface)
        {
            imported.post_error(
                v2::zxdg_imported_v2::Error::InvalidSurface,
                "the surface isn't an xdg_toplevel, or would be its own ancestor",
            );
        }
    }

    fn destroyed(
        &self,
        state: &mut Tessera,
        _: ClientId,
        imported: &v2::zxdg_imported_v2::ZxdgImportedV2,
    ) {
        state.drop_import(&self.0, &Imported::V2(imported.clone()));
    }
}
