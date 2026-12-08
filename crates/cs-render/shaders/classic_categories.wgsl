
@fragment
fn classic_category(in: Varyings) -> @location(0) vec4f {
    return category_pixel(draw.eye.w, shade_classic(in));
}
