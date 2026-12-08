
@fragment
fn world_category(in: WorldVaryings) -> @location(0) vec4f {
    return category_pixel(draw.eye.w, shade_world(in));
}
