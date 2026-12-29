/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What WebContent has to know of WebGL to create a context without waiting for it, and to answer the queries that every
//! context answers the same: the extensions, the limits of the implementation, the precision of its numbers, and the
//! names of the GPU. A context that no page draws with is asked for them ahead.

use libcompositing_rust::ipc_types::Compositing_WebGL_WebGLVersion;
use libcompositing_rust::ipc_types::compositor_web_content_client::messages::WebglIsReady;
use libcompositing_rust::webgl::vocabulary::sync_calls;
use libcompositing_rust::webgl::wire::{InlineData, SyncRequest, encode_reply, encode_sync_request, reply_data_spans};

use super::custom::{string_of_gl, supported_extensions};
use super::gl::GlFunctions;
use super::gl_constants::GL_NO_ERROR;
use super::replay::bytes_of_slice;

const GL_ALIASED_LINE_WIDTH_RANGE: u32 = 0x846E;
const GL_ALIASED_POINT_SIZE_RANGE: u32 = 0x846D;
const GL_FRAGMENT_SHADER: u32 = 0x8B30;
const GL_HIGH_FLOAT: u32 = 0x8DF2;
const GL_HIGH_INT: u32 = 0x8DF5;
const GL_LOW_FLOAT: u32 = 0x8DF0;
const GL_LOW_INT: u32 = 0x8DF3;
const GL_MAX_3D_TEXTURE_SIZE: u32 = 0x8073;
const GL_MAX_ARRAY_TEXTURE_LAYERS: u32 = 0x88FF;
const GL_MAX_COLOR_ATTACHMENTS: u32 = 0x8CDF;
const GL_MAX_COMBINED_FRAGMENT_UNIFORM_COMPONENTS: u32 = 0x8A33;
const GL_MAX_COMBINED_TEXTURE_IMAGE_UNITS: u32 = 0x8B4D;
const GL_MAX_COMBINED_UNIFORM_BLOCKS: u32 = 0x8A2E;
const GL_MAX_COMBINED_VERTEX_UNIFORM_COMPONENTS: u32 = 0x8A31;
const GL_MAX_CUBE_MAP_TEXTURE_SIZE: u32 = 0x851C;
const GL_MAX_DRAW_BUFFERS: u32 = 0x8824;
const GL_MAX_ELEMENTS_INDICES: u32 = 0x80E9;
const GL_MAX_ELEMENTS_VERTICES: u32 = 0x80E8;
const GL_MAX_ELEMENT_INDEX: u32 = 0x8D6B;
const GL_MAX_FRAGMENT_INPUT_COMPONENTS: u32 = 0x9125;
const GL_MAX_FRAGMENT_UNIFORM_BLOCKS: u32 = 0x8A2D;
const GL_MAX_FRAGMENT_UNIFORM_COMPONENTS: u32 = 0x8B49;
const GL_MAX_FRAGMENT_UNIFORM_VECTORS: u32 = 0x8DFD;
const GL_MAX_PROGRAM_TEXEL_OFFSET: u32 = 0x8905;
const GL_MAX_RENDERBUFFER_SIZE: u32 = 0x84E8;
const GL_MAX_SAMPLES: u32 = 0x8D57;
const GL_MAX_SERVER_WAIT_TIMEOUT: u32 = 0x9111;
const GL_MAX_TEXTURE_IMAGE_UNITS: u32 = 0x8872;
const GL_MAX_TEXTURE_LOD_BIAS: u32 = 0x84FD;
const GL_MAX_TEXTURE_MAX_ANISOTROPY_EXT: u32 = 0x84FF;
const GL_MAX_TEXTURE_SIZE: u32 = 0x0D33;
const GL_MAX_TRANSFORM_FEEDBACK_INTERLEAVED_COMPONENTS: u32 = 0x8C8A;
const GL_MAX_TRANSFORM_FEEDBACK_SEPARATE_ATTRIBS: u32 = 0x8C8B;
const GL_MAX_TRANSFORM_FEEDBACK_SEPARATE_COMPONENTS: u32 = 0x8C80;
const GL_MAX_UNIFORM_BLOCK_SIZE: u32 = 0x8A30;
const GL_MAX_UNIFORM_BUFFER_BINDINGS: u32 = 0x8A2F;
const GL_MAX_VARYING_COMPONENTS: u32 = 0x8B4B;
const GL_MAX_VARYING_VECTORS: u32 = 0x8DFC;
const GL_MAX_VERTEX_ATTRIBS: u32 = 0x8869;
const GL_MAX_VERTEX_OUTPUT_COMPONENTS: u32 = 0x9122;
const GL_MAX_VERTEX_TEXTURE_IMAGE_UNITS: u32 = 0x8B4C;
const GL_MAX_VERTEX_UNIFORM_BLOCKS: u32 = 0x8A2B;
const GL_MAX_VERTEX_UNIFORM_COMPONENTS: u32 = 0x8B4A;
const GL_MAX_VERTEX_UNIFORM_VECTORS: u32 = 0x8DFB;
const GL_MAX_VIEWPORT_DIMS: u32 = 0x0D3A;
const GL_MEDIUM_FLOAT: u32 = 0x8DF1;
const GL_MEDIUM_INT: u32 = 0x8DF4;
const GL_MIN_PROGRAM_TEXEL_OFFSET: u32 = 0x8904;
const GL_RENDERER: u32 = 0x1F01;
const GL_SUBPIXEL_BITS: u32 = 0x0D50;
const GL_UNIFORM_BUFFER_OFFSET_ALIGNMENT: u32 = 0x8A34;
const GL_VENDOR: u32 = 0x1F00;
const GL_VERTEX_SHADER: u32 = 0x8B31;

const INTEGERS_OF_EITHER_VERSION: [u32; 11] = [
    GL_MAX_COMBINED_TEXTURE_IMAGE_UNITS,
    GL_MAX_CUBE_MAP_TEXTURE_SIZE,
    GL_MAX_FRAGMENT_UNIFORM_VECTORS,
    GL_MAX_RENDERBUFFER_SIZE,
    GL_MAX_TEXTURE_IMAGE_UNITS,
    GL_MAX_TEXTURE_SIZE,
    GL_MAX_VARYING_VECTORS,
    GL_MAX_VERTEX_ATTRIBS,
    GL_MAX_VERTEX_TEXTURE_IMAGE_UNITS,
    GL_MAX_VERTEX_UNIFORM_VECTORS,
    GL_SUBPIXEL_BITS,
];

/// WebGL 1 has some of these with an extension only, and GL has an error for them until it is enabled.
const INTEGERS_OF_WEBGL2: [u32; 22] = [
    GL_MAX_3D_TEXTURE_SIZE,
    GL_MAX_ARRAY_TEXTURE_LAYERS,
    GL_MAX_COLOR_ATTACHMENTS,
    GL_MAX_COMBINED_UNIFORM_BLOCKS,
    GL_MAX_DRAW_BUFFERS,
    GL_MAX_ELEMENTS_INDICES,
    GL_MAX_ELEMENTS_VERTICES,
    GL_MAX_FRAGMENT_INPUT_COMPONENTS,
    GL_MAX_FRAGMENT_UNIFORM_BLOCKS,
    GL_MAX_FRAGMENT_UNIFORM_COMPONENTS,
    GL_MAX_PROGRAM_TEXEL_OFFSET,
    GL_MAX_SAMPLES,
    GL_MAX_TRANSFORM_FEEDBACK_INTERLEAVED_COMPONENTS,
    GL_MAX_TRANSFORM_FEEDBACK_SEPARATE_ATTRIBS,
    GL_MAX_TRANSFORM_FEEDBACK_SEPARATE_COMPONENTS,
    GL_MAX_UNIFORM_BUFFER_BINDINGS,
    GL_MAX_VARYING_COMPONENTS,
    GL_MAX_VERTEX_OUTPUT_COMPONENTS,
    GL_MAX_VERTEX_UNIFORM_BLOCKS,
    GL_MAX_VERTEX_UNIFORM_COMPONENTS,
    GL_MIN_PROGRAM_TEXEL_OFFSET,
    GL_UNIFORM_BUFFER_OFFSET_ALIGNMENT,
];

const LONG_INTEGERS_OF_WEBGL2: [u32; 5] = [
    GL_MAX_COMBINED_FRAGMENT_UNIFORM_COMPONENTS,
    GL_MAX_COMBINED_VERTEX_UNIFORM_COMPONENTS,
    GL_MAX_ELEMENT_INDEX,
    GL_MAX_SERVER_WAIT_TIMEOUT,
    GL_MAX_UNIFORM_BLOCK_SIZE,
];

const SHADER_TYPES: [u32; 2] = [GL_FRAGMENT_SHADER, GL_VERTEX_SHADER];
const PRECISION_TYPES: [u32; 6] = [
    GL_LOW_FLOAT,
    GL_MEDIUM_FLOAT,
    GL_HIGH_FLOAT,
    GL_LOW_INT,
    GL_MEDIUM_INT,
    GL_HIGH_INT,
];

#[derive(Clone, Debug, PartialEq)]
pub struct WebGLCapabilities {
    webgl2: bool,
    supported_extensions: Vec<String>,
    /// Synchronous calls, and the replies that every context has for them, as they travel.
    constants: Vec<(Vec<u8>, Vec<u8>)>,
}

struct Questions<'a> {
    gl: &'a GlFunctions,
    constants: Vec<(Vec<u8>, Vec<u8>)>,
}

impl Questions<'_> {
    fn take_errors(&self) -> bool {
        // NB: GL keeps an error of each kind, and a lost context has one forever.
        const MOST_ERRORS: usize = 8;
        // SAFETY: A context is current.
        let next_error = || unsafe { (self.gl.get_error)() };
        (0..MOST_ERRORS).take_while(|_| next_error() != GL_NO_ERROR).count() > 0
    }

    /// Keeps the reply, which `ask` lays out as the replayer does. A call that GL has an error for is left to the
    /// contexts of pages, which are to have that error as well.
    fn ask<R: SyncRequest>(&mut self, request: R, ask: impl FnOnce(&GlFunctions) -> Vec<u8>) {
        let reply = ask(self.gl);
        if self.take_errors() {
            return;
        }
        let mut call = Vec::new();
        if encode_sync_request(&mut call, &request, InlineData::NONE) {
            self.constants.push((call, reply));
        }
    }

    fn ask_for_integers<const COUNT: usize>(&mut self, pname: u32) {
        let buf_size = COUNT as i32;
        self.ask(sync_calls::GetIntegervRobustANGLERequest { pname, buf_size }, |gl| {
            let (mut length, mut data) = (0, [0_i32; COUNT]);
            // SAFETY: A context is current, and the pointers are room for what GL writes.
            unsafe { (gl.get_integerv_robust_angle)(pname, buf_size, &raw mut length, data.as_mut_ptr()) };
            let [span] = reply_data_spans::<sync_calls::GetIntegervRobustANGLEReply, 1>([size_of_val(&data)]);
            let reply = sync_calls::GetIntegervRobustANGLEReply { length, data: span };
            encode_reply(&reply, &[bytes_of_slice(&data)])
        });
    }

    fn ask_for_long_integer(&mut self, pname: u32) {
        let buf_size = 1;
        self.ask(sync_calls::GetInteger64vRobustANGLERequest { pname, buf_size }, |gl| {
            let (mut length, mut data) = (0, [0_i64; 1]);
            // SAFETY: As above.
            unsafe { (gl.get_integer64v_robust_angle)(pname, buf_size, &raw mut length, data.as_mut_ptr()) };
            let [span] = reply_data_spans::<sync_calls::GetInteger64vRobustANGLEReply, 1>([size_of_val(&data)]);
            let reply = sync_calls::GetInteger64vRobustANGLEReply { length, data: span };
            encode_reply(&reply, &[bytes_of_slice(&data)])
        });
    }

    fn ask_for_floats<const COUNT: usize>(&mut self, pname: u32) {
        let buf_size = COUNT as i32;
        self.ask(sync_calls::GetFloatvRobustANGLERequest { pname, buf_size }, |gl| {
            let (mut length, mut data) = (0, [0.0_f32; COUNT]);
            // SAFETY: As above.
            unsafe { (gl.get_floatv_robust_angle)(pname, buf_size, &raw mut length, data.as_mut_ptr()) };
            let [span] = reply_data_spans::<sync_calls::GetFloatvRobustANGLEReply, 1>([size_of_val(&data)]);
            let reply = sync_calls::GetFloatvRobustANGLEReply { length, data: span };
            encode_reply(&reply, &[bytes_of_slice(&data)])
        });
    }

    fn ask_for_precision(&mut self, shadertype: u32, precisiontype: u32) {
        let request = sync_calls::GetShaderPrecisionFormatRequest {
            shadertype,
            precisiontype,
        };
        self.ask(request, |gl| {
            let (mut range, mut precision) = ([0_i32; 2], [0_i32; 1]);
            let get_shader_precision_format = gl.get_shader_precision_format;
            // SAFETY: As above.
            unsafe {
                get_shader_precision_format(shadertype, precisiontype, range.as_mut_ptr(), precision.as_mut_ptr());
            };
            let sizes = [size_of_val(&range), size_of_val(&precision)];
            let spans = reply_data_spans::<sync_calls::GetShaderPrecisionFormatReply, 2>(sizes);
            let reply = sync_calls::GetShaderPrecisionFormatReply {
                range: spans[0],
                precision: spans[1],
            };
            encode_reply(&reply, &[bytes_of_slice(&range), bytes_of_slice(&precision)])
        });
    }

    fn ask_for_string(&mut self, name: u32) {
        self.ask(sync_calls::GetStringRequest { name }, |gl| {
            // SAFETY: A context is current, and the reply takes a copy of the string.
            encode_string_reply(unsafe { string_of_gl(gl, name) })
        });
    }
}

pub(super) fn encode_string_reply(string: &[u8]) -> Vec<u8> {
    let [value] = reply_data_spans::<sync_calls::GetStringReply, 1>([string.len()]);
    encode_reply(&sync_calls::GetStringReply { value }, &[string])
}

impl WebGLCapabilities {
    /// Asks the current context, a new one that the host made as it makes those of pages.
    pub fn of_current_context(gl: &GlFunctions, webgl2: bool) -> Self {
        let supported_extensions = supported_extensions(gl);
        let mut questions = Questions {
            gl,
            constants: Vec::new(),
        };
        questions.take_errors();
        for name in [GL_VENDOR, GL_RENDERER] {
            questions.ask_for_string(name);
        }
        for pname in INTEGERS_OF_EITHER_VERSION {
            questions.ask_for_integers::<1>(pname);
        }
        questions.ask_for_integers::<2>(GL_MAX_VIEWPORT_DIMS);
        for pname in [GL_ALIASED_LINE_WIDTH_RANGE, GL_ALIASED_POINT_SIZE_RANGE] {
            questions.ask_for_floats::<2>(pname);
        }
        for shader_type in SHADER_TYPES {
            for precision_type in PRECISION_TYPES {
                questions.ask_for_precision(shader_type, precision_type);
            }
        }
        if webgl2 {
            for pname in INTEGERS_OF_WEBGL2 {
                questions.ask_for_integers::<1>(pname);
            }
            for pname in LONG_INTEGERS_OF_WEBGL2 {
                questions.ask_for_long_integer(pname);
            }
            questions.ask_for_floats::<1>(GL_MAX_TEXTURE_LOD_BIAS);
        }
        // NB: WebContent asks for this only where a page enabled the extension. GL has an error for it until then.
        if supported_extensions
            .iter()
            .any(|extension| extension == "GL_EXT_texture_filter_anisotropic")
        {
            // SAFETY: A context is current, and the name is NUL-terminated.
            unsafe { (gl.request_extension_angle)(c"GL_EXT_texture_filter_anisotropic".as_ptr()) };
            questions.ask_for_floats::<1>(GL_MAX_TEXTURE_MAX_ANISOTROPY_EXT);
        }
        Self {
            webgl2,
            supported_extensions,
            constants: questions.constants,
        }
    }

    pub fn message(&self) -> WebglIsReady {
        let (constant_calls, constant_replies) = self.constants.iter().cloned().unzip();
        WebglIsReady {
            webgl_version: if self.webgl2 {
                Compositing_WebGL_WebGLVersion::WebGL2
            } else {
                Compositing_WebGL_WebGLVersion::WebGL1
            },
            supported_extensions: self.supported_extensions.iter().cloned().map(Into::into).collect(),
            constant_calls,
            constant_replies,
        }
    }
}
