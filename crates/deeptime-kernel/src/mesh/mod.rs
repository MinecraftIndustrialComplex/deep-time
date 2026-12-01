// SPDX-License-Identifier: MPL-2.0
//! Kernel mesh subsystem (M0b): the right-handed equal-angle `CubedSphere`, its dual mesh and
//! fixed-width stencil tables, point location, geodesic parallel transport, and conservative
//! restriction between every pair of supported face resolutions.

mod geometry;
mod restrict;
mod topology;

pub use geometry::{
    add3, cross3, dir_from_lat_lon, dir_to_face_xi_eta, dot3, face_rect_area_unit,
    face_xi_eta_to_dir, geodesic_angle, lat_lon, norm3, parallel_transport, scale3,
    spherical_quad_area, spherical_triangle_area, sub3, tangent_basis, try_normalize3,
};
pub use restrict::Restriction;
pub use topology::{
    CubedSphere, DualElement, Edge, KERNEL_FACE_RES, STENCIL_WIDTH, cell_center_dir,
};

#[cfg(test)]
mod tests;
