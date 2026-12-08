
override world_category: f32;

@fragment
fn sky_category(v: Varyings) -> @location(0) vec4f {
    return category_pixel(world_category, shade_sky(v));
}

@fragment
fn rain_category(v: Varyings) -> @location(0) vec4f {
    return category_pixel(world_category, shade_rain(v));
}

@fragment
fn weather_category(v: Varyings) -> @location(0) vec4f {
    return category_pixel(world_category, shade_weather(v));
}
