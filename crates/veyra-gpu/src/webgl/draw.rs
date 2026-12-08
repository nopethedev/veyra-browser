//! WebGL draw calls: turn the fixed-function state and bound objects into a
//! wgpu pipeline, bind group and render pass.  Split from `mod.rs` so the
//! resource model stays readable.

use super::*;

enum VertexSource {
    Temp { index: usize, offset: u64 },
}

enum BindResource {
    Uniform(usize),
    Texture(usize),
    Sampler(usize),
}

impl WebGLState {
    pub fn draw_arrays(&mut self, mode: u32, first: i32, count: i32) {
        if first < 0 || count < 0 {
            self.set_error(INVALID_VALUE);
            return;
        }
        if count == 0 {
            return;
        }
        if !matches!(mode, POINTS | LINES | LINE_LOOP | LINE_STRIP | TRIANGLES | TRIANGLE_STRIP | TRIANGLE_FAN) {
            self.set_error(INVALID_ENUM);
            return;
        }
        self.draw_inner(mode, first, count, None, 1);
    }

    pub fn draw_arrays_instanced(&mut self, mode: u32, first: i32, count: i32, instances: i32) {
        if instances < 0 {
            self.set_error(INVALID_VALUE);
            return;
        }
        if instances == 0 || count == 0 {
            return;
        }
        if first < 0 || count < 0 {
            self.set_error(INVALID_VALUE);
            return;
        }
        self.draw_inner(mode, first, count, None, instances as u32);
    }

    pub fn draw_elements_instanced(&mut self, mode: u32, count: i32, ty: u32, offset: i64, instances: i32) {
        if instances < 0 {
            self.set_error(INVALID_VALUE);
            return;
        }
        if instances == 0 {
            return;
        }
        self.instances_pending = instances as u32;
        self.draw_elements(mode, count, ty, offset);
        self.instances_pending = 1;
    }

    pub fn draw_elements(&mut self, mode: u32, count: i32, ty: u32, offset: i64) {
        if count < 0 || offset < 0 {
            self.set_error(INVALID_VALUE);
            return;
        }
        if count == 0 {
            return;
        }
        if !matches!(mode, POINTS | LINES | LINE_LOOP | LINE_STRIP | TRIANGLES | TRIANGLE_STRIP | TRIANGLE_FAN) {
            self.set_error(INVALID_ENUM);
            return;
        }
        if ty != UNSIGNED_BYTE && ty != UNSIGNED_SHORT && ty != UNSIGNED_INT {
            self.set_error(INVALID_ENUM);
            return;
        }
        let Some(element_buffer) = self.element_buffer else {
            self.set_error(INVALID_OPERATION);
            return;
        };
        let index_size = match ty {
            UNSIGNED_INT => 4u64,
            UNSIGNED_BYTE => 1,
            _ => 2,
        };
        let end = offset as u64 + count as u64 * index_size;
        let available = self.buffers.get(&element_buffer).map(|b| b.used_bytes).unwrap_or(0);
        if end > available {
            self.set_error(INVALID_OPERATION);
            return;
        }
        let instances = self.instances_pending.max(1);
        self.draw_inner(mode, 0, count, Some((ty, offset)), instances);
    }

    fn draw_inner(&mut self, mode: u32, first: i32, count: i32, indices: Option<(u32, i64)>, instances: u32) {
        if self.lost {
            return;
        }
        let Some(target) = self.target_info() else {
            self.set_error(INVALID_FRAMEBUFFER_OPERATION);
            return;
        };
        self.set_builtin_uniform("_veyra_target_size", &[target.width as f32, target.height as f32]);
        let vp_w = self.viewport[2].max(1).min(target.width as i32) as f32;
        let vp_h = self.viewport[3].max(1).min(target.height as i32) as f32;
        self.set_builtin_uniform("_veyra_point_viewport", &[vp_w, vp_h]);
        let fbo = self.current_framebuffer != 0;
        if fbo && std::env::var_os("VEYRA_GL_DEBUG").is_some() {
            let color = self.framebuffers.get(&self.current_framebuffer).and_then(|f| f.color);
            let id = match color { Some(Attachment::Texture(t)) => format!("texture {t}"), Some(Attachment::Renderbuffer(r)) => format!("renderbuffer {r}"), None => "none".into() };
            eprintln!("VEYRA-GL draw into framebuffer {} color {id}", self.current_framebuffer);
        }
        self.set_builtin_uniform("_veyra_fbo", &[if fbo { 1.0 } else { 0.0 }]);
        // The y flip for framebuffer objects mirrors the winding too.
        let front_face = match (fbo, self.front_face) {
            (true, CW) => CCW,
            (true, _) => CW,
            (false, f) => f,
        };
        let Some(program) = self.programs.get(&self.current_program) else {
            self.set_error(INVALID_OPERATION);
            return;
        };
        if !program.linked {
            self.set_error(INVALID_OPERATION);
            return;
        }
        let point_ids: Option<Vec<u32>> = if mode == POINTS {
            Some(match indices {
                Some((ty, offset)) => {
                    let Some(b) = self.element_buffer.and_then(|id| self.buffers.get(&id)) else {
                        self.set_error(INVALID_OPERATION);
                        return;
                    };
                    let width = match ty { UNSIGNED_BYTE => 1, UNSIGNED_SHORT => 2, _ => 4 };
                    (0..count as usize)
                        .map(|i| read_element_index(&b.data, offset as usize + i * width, width))
                        .collect()
                }
                None => (first as u32..(first as u32 + count as u32)).collect(),
            })
        } else {
            None
        };
        let point_mode = point_ids.is_some()
            && program.points.as_ref().is_some_and(|v| v.point_corner_location.is_some());
        let Some(variant) = (if point_mode { program.points.as_ref() } else { program.normal.as_ref() }) else {
            self.set_error(INVALID_OPERATION);
            return;
        };
        let (vertex_module, fragment_module, layout) = (&variant.vertex_module, &variant.fragment_module, &variant.layout);

        let mut used_attrs: Vec<(u32, GlslType)> = program
            .attributes
            .iter()
            .map(|(name, loc)| (*loc, program.attribute_types.get(name).copied().unwrap_or(GlslType::Vec4)))
            .collect();
        used_attrs.sort_by_key(|v| v.0);

        let mut owned_layouts: Vec<(u64, Vec<wgpu::VertexAttribute>)> = Vec::new();
        let mut step_modes: Vec<wgpu::VertexStepMode> = Vec::new();
        let mut vbuf_sources: Vec<VertexSource> = Vec::new();
        let mut temp_buffers: Vec<wgpu::Buffer> = Vec::new();
        let vertex_count = (first + count).max(1) as u32;

        for (loc, shader_ty) in &used_attrs {
            let attr = self.attribs.get(*loc as usize).copied().unwrap_or_default();
            if attr.enabled && attr.buffer.and_then(|id| self.buffers.get(&id)).is_some() {
                let source = self.buffers.get(&attr.buffer.unwrap()).unwrap();
                let stride = if attr.stride > 0 {
                    attr.stride as usize
                } else {
                    vertex_packed_size(attr.size, attr.ty) as usize
                };
                let (format, components) = default_vertex_format(*shader_ty);
                let stride_bytes = (components * 4) as usize;
                let vertices = ((source.data.len() + stride.max(1) - 1) / stride.max(1)).max(1);
                // An instanced attribute advances once per `divisor`
                // instances; wgpu steps once per instance, so values are
                // repeated for a divisor above 1.
                let per_instance = attr.divisor > 0 && point_ids.is_none();
                let out_count = if per_instance {
                    instances as usize
                } else {
                    point_ids.as_ref().map(|ids| ids.len() * 6).unwrap_or(vertices)
                };
                let mut bytes = vec![0u8; out_count * stride_bytes];
                for i in 0..out_count {
                    let source_index = if per_instance {
                        i / attr.divisor.max(1) as usize
                    } else {
                        point_ids.as_ref().map(|ids| ids[i / 6] as usize).unwrap_or(i)
                    };
                    for c in 0..components as usize {
                        let v = if c < attr.size as usize {
                            vertex_component(&source.data, attr.offset.max(0) as usize + source_index * stride + c * vertex_type_size(attr.ty), attr.ty, attr.normalized)
                        } else if c == 3 {
                            1.0
                        } else {
                            0.0
                        };
                        let at = i * stride_bytes + c * 4;
                        bytes[at..at + 4].copy_from_slice(&v.to_le_bytes());
                    }
                }
                let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("veyra webgl converted attribute"),
                    size: bytes.len().max(4) as u64,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                self.queue.write_buffer(&buffer, 0, &bytes);
                temp_buffers.push(buffer);
                vbuf_sources.push(VertexSource::Temp { index: temp_buffers.len() - 1, offset: 0 });
                owned_layouts.push((stride_bytes as u64, vec![wgpu::VertexAttribute { format, offset: 0, shader_location: *loc }]));
                step_modes.push(if per_instance { wgpu::VertexStepMode::Instance } else { wgpu::VertexStepMode::Vertex });
            } else {
                let (format, components) = default_vertex_format(*shader_ty);
                let stride = (components * 4) as u64;
                let out_vertices = point_ids.as_ref().map(|ids| ids.len() * 6).unwrap_or(vertex_count as usize);
                let mut bytes = vec![0u8; out_vertices * stride as usize];
                for i in 0..out_vertices {
                    for c in 0..components as usize {
                        let v = attr.values.get(c).copied().unwrap_or(if c == 3 { 1.0 } else { 0.0 });
                        let at = i * stride as usize + c * 4;
                        bytes[at..at + 4].copy_from_slice(&v.to_le_bytes());
                    }
                }
                let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("veyra webgl default attribute"),
                    size: bytes.len().max(4) as u64,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                self.queue.write_buffer(&buffer, 0, &bytes);
                temp_buffers.push(buffer);
                vbuf_sources.push(VertexSource::Temp { index: temp_buffers.len() - 1, offset: 0 });
                owned_layouts.push((stride.max(4), vec![wgpu::VertexAttribute { format, offset: 0, shader_location: *loc }]));
                step_modes.push(wgpu::VertexStepMode::Vertex);
            }
        }
        if point_mode {
            if let Some(loc) = variant.point_corner_location {
                let n = point_ids.as_ref().map(|ids| ids.len() * 6).unwrap_or(0);
                let mut bytes = vec![0u8; n * 4];
                for i in 0..n {
                    let corner = (i % 6) as f32;
                    bytes[i * 4..i * 4 + 4].copy_from_slice(&corner.to_le_bytes());
                }
                let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("veyra webgl point corners"),
                    size: bytes.len().max(4) as u64,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                });
                self.queue.write_buffer(&buffer, 0, &bytes);
                temp_buffers.push(buffer);
                vbuf_sources.push(VertexSource::Temp { index: temp_buffers.len() - 1, offset: 0 });
                owned_layouts.push((4, vec![wgpu::VertexAttribute { format: wgpu::VertexFormat::Float32, offset: 0, shader_location: loc }]));
                step_modes.push(wgpu::VertexStepMode::Vertex);
            }
        }
        let layouts: Vec<wgpu::VertexBufferLayout> = owned_layouts
            .iter()
            .zip(&step_modes)
            .map(|((stride, attrs), step)| wgpu::VertexBufferLayout {
                array_stride: *stride,
                step_mode: *step,
                attributes: attrs.as_slice(),
            })
            .collect();

        let mut uniform_buffers: Vec<wgpu::Buffer> = Vec::new();
        let mut texture_views: Vec<wgpu::TextureView> = Vec::new();
        let mut samplers: Vec<wgpu::Sampler> = Vec::new();
        let mut resources: Vec<(u32, BindResource)> = Vec::new();
        for b in &variant.bindings {
            let unit = || program.units.get(&(b.uniform, b.element)).copied().unwrap_or(0).max(0) as u32;
            match b.kind {
                BindingKind::Storage => {
                    let bytes = &variant.blocks[b.block];
                    let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
                        label: Some("veyra webgl uniforms"),
                        size: bytes.len().max(4) as u64,
                        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                        mapped_at_creation: false,
                    });
                    self.queue.write_buffer(&buffer, 0, bytes);
                    uniform_buffers.push(buffer);
                    resources.push((b.binding, BindResource::Uniform(uniform_buffers.len() - 1)));
                }
                BindingKind::TextureDepth => {
                    let tex = self
                        .texture_units
                        .get(&unit())
                        .and_then(|v| v.0)
                        .and_then(|id| self.textures.get(&id))
                        .filter(|t| t.format == wgpu::TextureFormat::Depth32Float);
                    let texture = tex.map(|t| &t.texture).unwrap_or(&self.default_depth_texture);
                    texture_views.push(texture.create_view(&wgpu::TextureViewDescriptor {
                        aspect: wgpu::TextureAspect::DepthOnly,
                        ..Default::default()
                    }));
                    resources.push((b.binding, BindResource::Texture(texture_views.len() - 1)));
                }
                BindingKind::Texture2D | BindingKind::TextureCube => {
                    let cube = matches!(b.kind, BindingKind::TextureCube);
                    let tex_id = self.texture_units.get(&unit()).and_then(|v| v.0);
                    // A colour sampler cannot read a depth texture's view.
                    let ok = tex_id
                        .and_then(|id| self.textures.get(&id))
                        .map(|t| texture_complete(t) && t.format != wgpu::TextureFormat::Depth32Float)
                        .unwrap_or(false);
                    if std::env::var_os("VEYRA_GL_DEBUG").is_some() {
                        eprintln!(
                            "VEYRA-GL draw program {} binding {} uniform {} element {} unit {} texture {:?} complete {ok}",
                            self.current_program, b.binding, program.active.get(b.uniform).map(|u| u.name.as_str()).unwrap_or("?"), b.element, unit(), tex_id
                        );
                    }
                    let view = if ok {
                        let t = self.textures.get(&tex_id.unwrap()).unwrap();
                        if cube && t.target == TEXTURE_CUBE_MAP {
                            cube_view(&t.texture)
                        } else {
                            t.texture.create_view(&wgpu::TextureViewDescriptor::default())
                        }
                    } else if cube {
                        cube_view(&self.default_cube_texture)
                    } else {
                        self.default_texture.create_view(&wgpu::TextureViewDescriptor::default())
                    };
                    texture_views.push(view);
                    resources.push((b.binding, BindResource::Texture(texture_views.len() - 1)));
                }
                BindingKind::Sampler | BindingKind::SamplerCompare => {
                    let tex = self.texture_units.get(&unit()).and_then(|v| v.0).and_then(|id| self.textures.get(&id));
                    let samp = self.bound_samplers.get(&unit()).and_then(|id| self.samplers.get(id));
                    let mut desc = sampler_descriptor(tex, samp);
                    if b.kind == BindingKind::SamplerCompare {
                        // `sampler2DShadow` compares with TEXTURE_COMPARE_FUNC.
                        let func = samp
                            .map(|s| s.compare_func)
                            .or_else(|| tex.and_then(|t| t.compare_func))
                            .unwrap_or(LEQUAL);
                        desc.compare = Some(depth_compare(func));
                        desc.lod_max_clamp = 0.0;
                    }
                    let sampler = self.device.create_sampler(&desc);
                    samplers.push(sampler);
                    resources.push((b.binding, BindResource::Sampler(samplers.len() - 1)));
                }
            }
        }
        resources.sort_by_key(|(binding, _)| *binding);
        let entries: Vec<wgpu::BindGroupEntry> = resources
            .iter()
            .map(|(binding, res)| wgpu::BindGroupEntry {
                binding: *binding,
                resource: match res {
                    BindResource::Uniform(i) => wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: &uniform_buffers[*i], offset: 0, size: None }),
                    BindResource::Texture(i) => wgpu::BindingResource::TextureView(&texture_views[*i]),
                    BindResource::Sampler(i) => wgpu::BindingResource::Sampler(&samplers[*i]),
                },
            })
            .collect();
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("veyra webgl bind"),
            layout,
            entries: &entries,
        });

        let pipeline_layout = self.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("veyra webgl"),
            bind_group_layouts: &[Some(layout)],
            immediate_size: 0,
        });
        let blend = if self.blend {
            Some(wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: blend_factor(self.blend_src),
                    dst_factor: blend_factor(self.blend_dst),
                    operation: blend_operation(self.blend_eq),
                },
                alpha: wgpu::BlendComponent {
                    src_factor: blend_factor(self.blend_src_alpha),
                    dst_factor: blend_factor(self.blend_dst_alpha),
                    operation: blend_operation(self.blend_eq),
                },
            })
        } else {
            None
        };
        let write_mask = wgpu::ColorWrites::from_bits_truncate(
            (if self.color_mask[0] { 1u32 } else { 0 })
                | (if self.color_mask[1] { 2 } else { 0 })
                | (if self.color_mask[2] { 4 } else { 0 })
                | (if self.color_mask[3] { 8 } else { 0 }),
        );
        let layouts_owned: Vec<Option<wgpu::VertexBufferLayout>> = layouts.into_iter().map(Some).collect();
        let cache_key = pipeline_key(
            program,
            self.current_program,
            mode,
            &layouts_owned,
            target.format,
            target.depth.is_some(),
            front_face,
            self.cull_face,
            self.depth_test,
            self.depth_mask,
            self.depth_func,
            self.blend,
            self.blend_src,
            self.blend_dst,
            self.blend_src_alpha,
            self.blend_dst_alpha,
            self.blend_eq,
            self.color_mask,
            point_mode,
        );
        let cached = { self.pipeline_cache.borrow().get(&cache_key).cloned() };
        let pipeline = if let Some(cached) = cached {
            cached
        } else {
            let created = self.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("veyra webgl"),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: vertex_module,
                    entry_point: Some("main"),
                    compilation_options: Default::default(),
                    buffers: &layouts_owned,
                },
                fragment: Some(wgpu::FragmentState {
                    module: fragment_module,
                    entry_point: Some("main"),
                    compilation_options: Default::default(),
                    targets: &[target.format.map(|format| wgpu::ColorTargetState { format, blend, write_mask })],
                }),
                primitive: wgpu::PrimitiveState {
                    topology: if point_mode { wgpu::PrimitiveTopology::TriangleList } else { primitive_topology(mode) },
                    strip_index_format: None,
                    front_face: if front_face == CW { wgpu::FrontFace::Cw } else { wgpu::FrontFace::Ccw },
                    cull_mode: if point_mode { None } else { match self.cull_face {
                        FRONT => Some(wgpu::Face::Front),
                        BACK => Some(wgpu::Face::Back),
                        FRONT_AND_BACK => Some(wgpu::Face::Front),
                        _ => None,
                    } },
                    polygon_mode: wgpu::PolygonMode::Fill,
                    conservative: false,
                    unclipped_depth: false,
                },
                depth_stencil: target.depth.as_ref().map(|_| wgpu::DepthStencilState {
                    format: wgpu::TextureFormat::Depth32Float,
                    depth_write_enabled: Some(self.depth_mask),
                    depth_compare: Some(if self.depth_test { depth_compare(self.depth_func) } else { wgpu::CompareFunction::Always }),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            });
            self.pipeline_creations.set(self.pipeline_creations.get() + 1);
            self.pipeline_cache.borrow_mut().insert(cache_key, created.clone());
            created
        };

        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("veyra webgl draw") });
        let converted_index_buffer: Option<wgpu::Buffer>;
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("veyra webgl draw"),
                color_attachments: &[target.color.as_ref().map(|view| wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: target.depth.as_ref().map(|view| wgpu::RenderPassDepthStencilAttachment {
                    view,
                    depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bind_group, &[]);
            for (slot, source) in vbuf_sources.iter().enumerate() {
                match source {
                    VertexSource::Temp { index, offset } => {
                        if let Some(b) = temp_buffers.get(*index) {
                            pass.set_vertex_buffer(slot as u32, b.slice(*offset..));
                        }
                    }
                }
            }
            let vx = self.viewport[0].max(0);
            // GL rows count from the bottom. The default framebuffer is
            // stored top-down; a framebuffer object is drawn y-flipped, so
            // its rows are already in GL order.
            let vy = if fbo { self.viewport[1].max(0) } else { (target.height as i32 - self.viewport[1] - self.viewport[3]).max(0) };
            let vw = self.viewport[2].max(1).min(target.width as i32);
            let vh = self.viewport[3].max(1).min(target.height as i32);
            pass.set_viewport(vx as f32, vy as f32, vw as f32, vh as f32, 0.0, 1.0);
            if self.scissor_test {
                let sy = if fbo { self.scissor[1].max(0) } else { (target.height as i32 - self.scissor[1] - self.scissor[3]).max(0) };
                let sw = self.scissor[2].max(0).min(target.width as i32) as u32;
                let sh = self.scissor[3].max(0).min(target.height as i32) as u32;
                if sw > 0 && sh > 0 {
                    pass.set_scissor_rect(self.scissor[0].max(0) as u32, sy as u32, sw, sh);
                }
            }
            if point_mode {
                let n = point_ids.as_ref().map(|ids| ids.len() * 6).unwrap_or(0);
                pass.draw(0..n as u32, 0..instances);
            } else if let Some((ty, offset)) = indices {
                if let Some(id) = self.element_buffer {
                    if let Some(b) = self.buffers.get(&id) {
                        let index_width = match ty {
                            UNSIGNED_INT => 4usize,
                            UNSIGNED_BYTE => 1,
                            _ => 2,
                        };
                        let read_index = |i: usize| -> u32 {
                            let at = offset as usize + i * index_width;
                            match index_width {
                                1 => b.data.get(at).copied().unwrap_or(0) as u32,
                                2 => u16::from_le_bytes([b.data.get(at).copied().unwrap_or(0), b.data.get(at + 1).copied().unwrap_or(0)]) as u32,
                                _ => u32::from_le_bytes([
                                    b.data.get(at).copied().unwrap_or(0), b.data.get(at + 1).copied().unwrap_or(0),
                                    b.data.get(at + 2).copied().unwrap_or(0), b.data.get(at + 3).copied().unwrap_or(0),
                                ]),
                            }
                        };
                        let values: Vec<u32> = (0..count as usize).map(read_index).collect();
                        if mode == TRIANGLE_FAN || mode == LINE_LOOP {
                            let mut generated = Vec::new();
                            if mode == TRIANGLE_FAN {
                                for i in 1..values.len().saturating_sub(1) {
                                    generated.extend_from_slice(&[values[0], values[i], values[i + 1]]);
                                }
                            } else {
                                for i in 0..values.len().saturating_sub(1) {
                                    generated.extend_from_slice(&[values[i], values[i + 1]]);
                                }
                                if values.len() > 1 {
                                    generated.extend_from_slice(&[values[values.len() - 1], values[0]]);
                                }
                            }
                            converted_index_buffer = Some(make_index_buffer(&self.device, &self.queue, &generated));
                            pass.set_index_buffer(converted_index_buffer.as_ref().unwrap().slice(..), wgpu::IndexFormat::Uint32);
                            pass.draw_indexed(0..generated.len() as u32, 0, 0..instances);
                        } else if ty == UNSIGNED_BYTE {
                            let mut wide = Vec::with_capacity(values.len() * 2);
                            for v in &values {
                                wide.extend_from_slice(&(*v as u16).to_le_bytes());
                            }
                            let index = self.device.create_buffer(&wgpu::BufferDescriptor {
                                label: Some("veyra webgl uint8 indices"),
                                size: wide.len().max(2) as u64,
                                usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                                mapped_at_creation: false,
                            });
                            self.queue.write_buffer(&index, 0, &wide);
                            converted_index_buffer = Some(index);
                            pass.set_index_buffer(converted_index_buffer.as_ref().unwrap().slice(..), wgpu::IndexFormat::Uint16);
                            pass.draw_indexed(0..count as u32, 0, 0..instances);
                        } else {
                            let format = if ty == UNSIGNED_INT { wgpu::IndexFormat::Uint32 } else { wgpu::IndexFormat::Uint16 };
                            pass.set_index_buffer(b.buffer.slice(offset as u64..), format);
                            pass.draw_indexed(0..count as u32, 0, 0..instances);
                        }
                    }
                }
            } else if mode == TRIANGLE_FAN {
                let idx = fan_indices(count as u32);
                let buffer = make_index_buffer(&self.device, &self.queue, &idx);
                pass.set_index_buffer(buffer.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..idx.len() as u32, first, 0..instances);
            } else if mode == LINE_LOOP {
                let idx = loop_indices(count as u32);
                let buffer = make_index_buffer(&self.device, &self.queue, &idx);
                pass.set_index_buffer(buffer.slice(..), wgpu::IndexFormat::Uint32);
                pass.draw_indexed(0..idx.len() as u32, first, 0..instances);
            } else {
                pass.draw(first as u32..(first as u32 + count as u32), 0..instances);
            }
        }
        self.queue.submit(Some(encoder.finish()));
    }
}


fn round_up(value: usize, align: usize) -> usize {
    if align <= 1 { value } else { value.div_ceil(align) * align }
}

fn cube_view(texture: &wgpu::Texture) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        label: Some("veyra webgl cube view"),
        dimension: Some(wgpu::TextureViewDimension::Cube),
        array_layer_count: Some(6),
        ..Default::default()
    })
}

fn texture_complete(t: &TextureObject) -> bool {
    if t.target == TEXTURE_CUBE_MAP && (t.width != t.height || !t.uploaded_faces.iter().all(|v| *v)) {
        return false;
    }
    let pot = t.width.is_power_of_two() && t.height.is_power_of_two();
    let mip = matches!(t.min_filter, NEAREST_MIPMAP_NEAREST | LINEAR_MIPMAP_NEAREST | NEAREST_MIPMAP_LINEAR | LINEAR_MIPMAP_LINEAR);
    if !pot {
        return !mip && t.wrap_s == CLAMP_TO_EDGE && t.wrap_t == CLAMP_TO_EDGE;
    }
    if mip && t.mip_levels > 1 && !t.mips_generated {
        return false;
    }
    true
}

fn sampler_descriptor(tex: Option<&TextureObject>, samp: Option<&SamplerObject>) -> wgpu::SamplerDescriptor<'static> {
    let address = |mode: u32| match mode {
        CLAMP_TO_EDGE => wgpu::AddressMode::ClampToEdge,
        MIRRORED_REPEAT => wgpu::AddressMode::MirrorRepeat,
        _ => wgpu::AddressMode::Repeat,
    };
    let (min, mag, wrap_s, wrap_t) = samp
        .map(|s| (s.min_filter, s.mag_filter, s.wrap_s, s.wrap_t))
        .or_else(|| tex.map(|t| (t.min_filter, t.mag_filter, t.wrap_s, t.wrap_t)))
        .unwrap_or((LINEAR, LINEAR, CLAMP_TO_EDGE, CLAMP_TO_EDGE));
    wgpu::SamplerDescriptor {
        label: Some("veyra webgl sampler"),
        address_mode_u: address(wrap_s),
        address_mode_v: address(wrap_t),
        address_mode_w: wgpu::AddressMode::ClampToEdge,
        mag_filter: if mag == NEAREST { wgpu::FilterMode::Nearest } else { wgpu::FilterMode::Linear },
        min_filter: if matches!(min, NEAREST | NEAREST_MIPMAP_NEAREST | NEAREST_MIPMAP_LINEAR) {
            wgpu::FilterMode::Nearest
        } else {
            wgpu::FilterMode::Linear
        },
        mipmap_filter: if matches!(min, NEAREST | LINEAR) || matches!(min, NEAREST_MIPMAP_NEAREST | LINEAR_MIPMAP_NEAREST) {
            wgpu::MipmapFilterMode::Nearest
        } else {
            wgpu::MipmapFilterMode::Linear
        },
        lod_min_clamp: 0.0,
        // A non-mipmap minification filter reads only the base level. Letting
        // the LOD reach the (unfilled) lower levels made a cleared shadow map
        // sample black wherever it was minified.
        lod_max_clamp: if matches!(min, NEAREST | LINEAR) { 0.0 } else { 32.0 },
        compare: None,
        anisotropy_clamp: 1,
        border_color: None,
    }
}

fn vertex_packed_size(size: i32, ty: u32) -> u64 {
    let unit = match ty {
        BYTE | UNSIGNED_BYTE => 1,
        SHORT | UNSIGNED_SHORT => 2,
        _ => 4,
    };
    (size.max(1) as u64) * unit
}

fn default_vertex_format(ty: GlslType) -> (wgpu::VertexFormat, u32) {
    match ty {
        GlslType::Float => (wgpu::VertexFormat::Float32, 1),
        GlslType::Vec2 => (wgpu::VertexFormat::Float32x2, 2),
        GlslType::Vec3 => (wgpu::VertexFormat::Float32x3, 3),
        _ => (wgpu::VertexFormat::Float32x4, 4),
    }
}

fn primitive_topology(mode: u32) -> wgpu::PrimitiveTopology {
    match mode {
        POINTS => wgpu::PrimitiveTopology::PointList,
        LINES => wgpu::PrimitiveTopology::LineList,
        LINE_LOOP => wgpu::PrimitiveTopology::LineList,
        LINE_STRIP => wgpu::PrimitiveTopology::LineStrip,
        TRIANGLE_STRIP => wgpu::PrimitiveTopology::TriangleStrip,
        TRIANGLE_FAN => wgpu::PrimitiveTopology::TriangleList,
        _ => wgpu::PrimitiveTopology::TriangleList,
    }
}

fn blend_factor(f: u32) -> wgpu::BlendFactor {
    match f {
        ZERO => wgpu::BlendFactor::Zero,
        ONE => wgpu::BlendFactor::One,
        SRC_COLOR => wgpu::BlendFactor::Src,
        ONE_MINUS_SRC_COLOR => wgpu::BlendFactor::OneMinusSrc,
        SRC_ALPHA => wgpu::BlendFactor::SrcAlpha,
        ONE_MINUS_SRC_ALPHA => wgpu::BlendFactor::OneMinusSrcAlpha,
        DST_ALPHA => wgpu::BlendFactor::DstAlpha,
        ONE_MINUS_DST_ALPHA => wgpu::BlendFactor::OneMinusDstAlpha,
        DST_COLOR => wgpu::BlendFactor::Dst,
        ONE_MINUS_DST_COLOR => wgpu::BlendFactor::OneMinusDst,
        SRC_ALPHA_SATURATE => wgpu::BlendFactor::SrcAlphaSaturated,
        _ => wgpu::BlendFactor::One,
    }
}

fn blend_operation(op: u32) -> wgpu::BlendOperation {
    match op {
        FUNC_SUBTRACT => wgpu::BlendOperation::Subtract,
        FUNC_REVERSE_SUBTRACT => wgpu::BlendOperation::ReverseSubtract,
        MIN => wgpu::BlendOperation::Min,
        MAX => wgpu::BlendOperation::Max,
        _ => wgpu::BlendOperation::Add,
    }
}

fn depth_compare(func: u32) -> wgpu::CompareFunction {
    match func {
        NEVER => wgpu::CompareFunction::Never,
        LESS => wgpu::CompareFunction::Less,
        EQUAL => wgpu::CompareFunction::Equal,
        LEQUAL => wgpu::CompareFunction::LessEqual,
        GREATER => wgpu::CompareFunction::Greater,
        NOTEQUAL => wgpu::CompareFunction::NotEqual,
        GEQUAL => wgpu::CompareFunction::GreaterEqual,
        _ => wgpu::CompareFunction::Always,
    }
}

fn fan_indices(count: u32) -> Vec<u32> {
    let mut out = Vec::new();
    for i in 1..count.saturating_sub(1) {
        out.extend_from_slice(&[0, i, i + 1]);
    }
    out
}

fn loop_indices(count: u32) -> Vec<u32> {
    let mut out = Vec::new();
    for i in 0..count.saturating_sub(1) {
        out.extend_from_slice(&[i, i + 1]);
    }
    if count > 1 {
        out.extend_from_slice(&[count - 1, 0]);
    }
    out
}

fn make_index_buffer(device: &wgpu::Device, queue: &wgpu::Queue, idx: &[u32]) -> wgpu::Buffer {
    let bytes: Vec<u8> = idx.iter().flat_map(|i| i.to_le_bytes()).collect();
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("veyra webgl generated index"),
        size: bytes.len().max(4) as u64,
        usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    queue.write_buffer(&buffer, 0, &bytes);
    buffer
}


fn vertex_type_size(ty: u32) -> usize {
    match ty {
        BYTE | UNSIGNED_BYTE => 1,
        SHORT | UNSIGNED_SHORT => 2,
        INT | UNSIGNED_INT | FLOAT => 4,
        _ => 4,
    }
}

fn vertex_component(data: &[u8], at: usize, ty: u32, normalized: bool) -> f32 {
    let end = at + vertex_type_size(ty);
    if end > data.len() {
        return 0.0;
    }
    match ty {
        BYTE => {
            let v = data[at] as i8;
            if normalized { (v as f32 / 127.0).clamp(-1.0, 1.0) } else { v as f32 }
        }
        UNSIGNED_BYTE => {
            let v = data[at];
            if normalized { v as f32 / 255.0 } else { v as f32 }
        }
        SHORT => {
            let v = i16::from_le_bytes([data[at], data[at + 1]]);
            if normalized { (v as f32 / 32767.0).clamp(-1.0, 1.0) } else { v as f32 }
        }
        UNSIGNED_SHORT => {
            let v = u16::from_le_bytes([data[at], data[at + 1]]);
            if normalized { v as f32 / 65535.0 } else { v as f32 }
        }
        INT => i32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]) as f32,
        UNSIGNED_INT => u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]) as f32,
        FLOAT => f32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]),
        _ => 0.0,
    }
}

fn read_element_index(data: &[u8], at: usize, width: usize) -> u32 {
    match width {
        1 => data.get(at).copied().unwrap_or(0) as u32,
        2 => u16::from_le_bytes([data.get(at).copied().unwrap_or(0), data.get(at + 1).copied().unwrap_or(0)]) as u32,
        _ => u32::from_le_bytes([
            data.get(at).copied().unwrap_or(0),
            data.get(at + 1).copied().unwrap_or(0),
            data.get(at + 2).copied().unwrap_or(0),
            data.get(at + 3).copied().unwrap_or(0),
        ]),
    }
}

fn pipeline_key(
    program: &ProgramObject,
    program_id: u32,
    mode: u32,
    layouts: &[Option<wgpu::VertexBufferLayout>],
    target_format: Option<wgpu::TextureFormat>,
    has_depth: bool,
    front_face: u32,
    cull_face: u32,
    depth_test: bool,
    depth_mask: bool,
    depth_func: u32,
    blend: bool,
    blend_src: u32,
    blend_dst: u32,
    blend_src_alpha: u32,
    blend_dst_alpha: u32,
    blend_eq: u32,
    color_mask: [bool; 4],
    point_mode: bool,
) -> u64 {
    let mut h = DefaultHasher::new();
    program_id.hash(&mut h);
    // The link generation changes whenever the program's shaders change.
    program.link_generation.hash(&mut h);
    mode.hash(&mut h);
    has_depth.hash(&mut h);
    format!("{:?}", target_format).hash(&mut h);
    front_face.hash(&mut h);
    cull_face.hash(&mut h);
    depth_test.hash(&mut h);
    depth_mask.hash(&mut h);
    depth_func.hash(&mut h);
    blend.hash(&mut h);
    blend_src.hash(&mut h);
    blend_dst.hash(&mut h);
    blend_src_alpha.hash(&mut h);
    blend_dst_alpha.hash(&mut h);
    blend_eq.hash(&mut h);
    color_mask.hash(&mut h);
    point_mode.hash(&mut h);
    for layout in layouts {
        if let Some(layout) = layout {
            layout.array_stride.hash(&mut h);
            layout.step_mode.hash(&mut h);
            for a in layout.attributes {
                a.shader_location.hash(&mut h);
                a.offset.hash(&mut h);
                format!("{:?}", a.format).hash(&mut h);
            }
        }
    }
    h.finish()
}
