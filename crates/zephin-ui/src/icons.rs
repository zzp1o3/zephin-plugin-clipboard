//! 应用图标与模块图标：模块图标复用 PowerToys 仓库里的设置页模块图标（PNG，36×36）。

use egui::{ColorImage, Context, TextureFilter, TextureHandle, TextureOptions};

/// 略图放大时用双线性 + 多级渐远纹理（避免 256px 缩到 32px 时出现锯齿）。
fn icon_texture_options() -> TextureOptions {
    TextureOptions::LINEAR.with_mipmap_mode(Some(TextureFilter::Linear))
}

/// 应用图标（用户提供的像素图标）纹理；缓存在 egui Context 里。
pub fn app_icon(ctx: &Context) -> TextureHandle {
    let key = egui::Id::unique("zephin_app_icon");
    if let Some(handle) = ctx.data(|d| d.get_temp::<TextureHandle>(key)) {
        return handle;
    }
    let rgba = image::load_from_memory(include_bytes!("../../../assets/icons/zephin.png"))
        .expect("应用图标解码失败")
        .to_rgba8();
    let (w, h) = rgba.dimensions();
    let color_image = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], rgba.as_raw());
    let handle = ctx.load_texture("zephin_app_icon", color_image, icon_texture_options());
    ctx.data_mut(|d| d.insert_temp(key, handle.clone()));
    handle
}

/// 模块 id -> 内嵌的 PowerToys 图标字节。
pub fn module_icon_bytes(id: &str) -> Option<&'static [u8]> {
    Some(match id {
        "always_on_top" => include_bytes!("../../../assets/module_icons/always_on_top.png"),
        "color_picker" => include_bytes!("../../../assets/module_icons/color_picker.png"),
        "environment_variables" => {
            include_bytes!("../../../assets/module_icons/environment_variables.png")
        }
        "hosts" => include_bytes!("../../../assets/module_icons/hosts.png"),
        "image_resizer" => include_bytes!("../../../assets/module_icons/image_resizer.png"),
        "light_switch" => include_bytes!("../../../assets/module_icons/light_switch.png"),
        "measure_tool" => include_bytes!("../../../assets/module_icons/measure_tool.png"),
        "peek" => include_bytes!("../../../assets/module_icons/peek.png"),
        "power_rename" => include_bytes!("../../../assets/module_icons/power_rename.png"),
        "cmd_not_found" => include_bytes!("../../../assets/module_icons/cmd_not_found.png"),
        _ => return None,
    })
}

/// 获取（并按需首次加载）模块图标纹理；缓存在 egui Context 里。
pub fn module_icon(ctx: &Context, id: &str) -> Option<TextureHandle> {
    let key = egui::Id::unique(("zephin_module_icon", id));
    if let Some(handle) = ctx.data(|d| d.get_temp::<TextureHandle>(key)) {
        return Some(handle);
    }
    let bytes = module_icon_bytes(id)?;
    let rgba = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (w, h) = rgba.dimensions();
    let color_image = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], rgba.as_raw());
    let handle = ctx.load_texture(
        format!("zephin_module_icon_{id}"),
        color_image,
        icon_texture_options(),
    );
    ctx.data_mut(|d| d.insert_temp(key, handle.clone()));
    Some(handle)
}

/// 通用内嵌 PNG 图标纹理（按 key 缓存在 egui Context 里）。
fn cached_png_texture(ctx: &Context, key: &str, bytes: &'static [u8]) -> TextureHandle {
    let id = egui::Id::unique(("zephin_png_icon", key));
    if let Some(handle) = ctx.data(|d| d.get_temp::<TextureHandle>(id)) {
        return handle;
    }
    let rgba = image::load_from_memory(bytes)
        .expect("内嵌 PNG 图标解码失败")
        .to_rgba8();
    let (w, h) = rgba.dimensions();
    let color_image = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], rgba.as_raw());
    let handle = ctx.load_texture(
        format!("zephin_png_icon_{key}"),
        color_image,
        icon_texture_options(),
    );
    ctx.data_mut(|d| d.insert_temp(id, handle.clone()));
    handle
}

/// 插件市场页图标（用户提供素材，编译期内嵌，不引用外部路径）。
pub fn plugin_market_icon(ctx: &Context) -> TextureHandle {
    cached_png_texture(
        ctx,
        "plugin_market",
        include_bytes!("../../../assets/icons/plugin_market.png"),
    )
}

/// 侧边栏「扩展」分组图标（用户提供素材，编译期内嵌，按尺寸等比适配）。
pub fn extension_group_icon(ctx: &Context) -> TextureHandle {
    cached_png_texture(
        ctx,
        "pintu",
        include_bytes!("../../../assets/icons/pintu.png"),
    )
}

/// 插件扩展侧边栏图标：按插件 id 匹配内嵌图标，其余返回 None 走通用绘制。
pub fn plugin_extension_icon(ctx: &Context, plugin_id: &str) -> Option<TextureHandle> {
    match plugin_id {
        "com.zephin.inputtip-cursor" => Some(cached_png_texture(
            ctx,
            "inputtip_cursor",
            include_bytes!("../../../assets/icons/inputtip_cursor.png"),
        )),
        "com.zephin.translate" => Some(cached_png_texture(
            ctx,
            "fanyi",
            include_bytes!("../../../assets/icons/fanyi.png"),
        )),
        "com.zephin.screenshot" => Some(cached_png_texture(
            ctx,
            "jietu",
            include_bytes!("../../../assets/icons/jietu.png"),
        )),
        "com.zephin.oppopods" => Some(cached_png_texture(
            ctx,
            "ruererji",
            include_bytes!("../../../assets/icons/ruererji.png"),
        )),
        "com.zephin.clipboard" => Some(cached_png_texture(
            ctx,
            "clipboard",
            include_bytes!("../../../assets/icons/clipboard.png"),
        )),
        "com.zephin.mediabar" => Some(cached_png_texture(
            ctx,
            "mediabar",
            include_bytes!("../../../assets/icons/mediabar.png"),
        )),
        _ => None,
    }
}
