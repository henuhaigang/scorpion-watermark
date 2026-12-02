# Scorpion Watermark — 需求与技术方案

## 1. 项目概述

**项目名称**：Scorpion Watermark
**项目代号**：scorpion-watermark
**目标**：macOS 桌面端水印工具，支持图片和 PDF 的可见水印与隐形水印，要求本地离线处理，跨平台架构可扩展。

**平台**：macOS 11.0+（Intel + Apple Silicon Universal Binary）、iOS 15.0+、Android API 24+
**技术栈**：Tauri v2 + Rust（后端）+ React + TypeScript + Vite（前端）

## 2. 功能需求

### 2.1 一期必须功能（MVP）

| 编号 | 功能 | 验收标准 |
|---|---|---|
| F1 | 文字水印自定义 + 斜向铺满 + 实时预览 | 用户输入文字后，预览画布立即显示斜向平铺效果 |
| F2 | 隐形水印（防裁剪/防PS/溯源） | 裁剪图片后仍能提取水印；JPEG 重压缩后仍能提取 |
| F3 | 另存新文件 + 去除隐私元数据 | 输出文件不含 EXIF/GPS/IPTC/XMP |
| F4 | 支持 JPG/PNG/HEIC/RAW/GIF + PDF | 所有格式可加载、预览、导出 |
| F5 | 预设模板保存/加载/删除 | 参数配置可持久化为 JSON，一键复用 |

### 2.2 一期不做的

批量处理、视频水印、Word 水印、Windows 端、动态水印。

### 2.3 关键交互细节

- 水印模式：**铺满模式**（斜向平铺，角度可调，默认 -45°）和**单点模式**（九宫格定位 + 自定义坐标）
- 可调参数：透明度、字号、旋转角度、颜色、描边颜色/宽度、阴影
- 输出：不覆盖原文件，用户指定输出路径，格式可选 JPG/PNG/HEIC/与原格式相同

## 3. 技术架构

### 3.1 目录结构

```
scorpion-watermark/
├── SPEC.md                    # 本文件
├── AGENTS.md                  # OpenCode 项目规则
├── src-tauri/
│   ├── Cargo.toml
│   ├── tauri.conf.json        # 主配置（桌面端）
│   ├── tauri.android.conf.json   # Android 专用配置（CLI 自动合并）
│   ├── tauri.ios.conf.json       # iOS 专用配置（CLI 自动合并）
│   ├── capabilities/
│   ├── gen/
│   │   └── apple/ScorpionWatermark/Resources/LaunchScreen.storyboard
│   └── src/
│       ├── main.rs
│       ├── lib.rs
│       ├── commands/
│       │   ├── mod.rs
│       │   ├── file.rs        # 打开/读取文件
│       │   ├── preview.rs     # 生成预览缩略图
│       │   ├── export.rs      # 导出处理后的文件
│       │   ├── preset.rs      # 预设模板 CRUD
│       │   └── image_picker.rs # 移动端图片选择（相册/相机/文件）
│       └── core/
│           ├── mod.rs
│           ├── config.rs      # WatermarkConfig 数据结构
│           ├── image_loader.rs
│           ├── visible_watermark.rs
│           ├── invisible_watermark.rs
│           ├── pdf_watermark.rs
│           ├── metadata_cleaner.rs
│           └── pipeline.rs    # 处理管线编排
├── src/
│   ├── App.tsx
│   ├── store/useWatermarkStore.ts
│   ├── components/
│   │   ├── FileDropZone.tsx
│   │   ├── PreviewCanvas.tsx
│   │   ├── VisiblePanel.tsx
│   │   ├── InvisiblePanel.tsx
│   │   ├── OutputPanel.tsx
│   │   └── PresetBar.tsx
│   └── types/watermark.ts
└── package.json
```

### 3.2 关键数据结构

```rust
// config.rs — 前后端共享，serde 序列化，camelCase
pub struct WatermarkConfig {
    pub visible: VisibleWatermark,
    pub invisible: Option<InvisibleWatermark>,
    pub output: OutputConfig,
}

pub struct VisibleWatermark {
    pub enabled: bool,
    pub text: String,
    pub mode: TileMode,          // Tile | Single
    pub angle: f32,              // 默认 -45
    pub opacity: f32,
    pub font_size: f32,
    pub color: String,
    pub stroke_color: Option<String>,
    pub stroke_width: f32,
    pub shadow: Option<ShadowConfig>,
    pub position: Option<GridPosition>,   // 单点模式
    pub custom_xy: Option<[f32; 2]>,
}

pub struct InvisibleWatermark {
    pub payload: String,   // 溯源信息（用户ID/订单号/时间戳）
    pub key: String,       // 密钥
}

pub struct OutputConfig {
    pub format: OutputFormat,    // Jpeg | Png | Heic | SameAsInput
    pub strip_metadata: bool,    // 默认 true
}
```

### 3.3 依赖清单

```toml
[dependencies]
tauri = { version = "2", features = ["protocol-asset"] }
tauri-plugin-dialog = "2"
tauri-plugin-fs = "2"
serde = { version = "1", features = ["derive"] }
serde_json = "1"
image = { version = "0.25", features = ["jpeg", "png", "gif", "webp"] }
imageproc = "0.25"
ab_glyph = "0.2"
lopdf = "0.34"
blind_watermark = "0.2"
kamadak-exif = "0.6"
img-parts = "0.3"

[target.'cfg(target_os = "macos")'.dependencies]
objc2 = "0.5"
core-foundation = "0.10"
core-graphics = "0.24"
```

### 3.4 处理管线

```
输入文件 → image_loader 加载为 RGBA 位图
         → visible_watermark 叠加可见水印（文字斜铺/单点）
         → invisible_watermark 嵌入隐形水印（DWT-DCT-SVD）
         → metadata_cleaner 剥离 EXIF/GPS/IPTC/XMP
         → 编码写出到用户指定路径
```

PDF 使用 `lopdf` 加载，为每页在原有内容流之后追加透明水印图像图层。
页面原有内容流、矢量图形及文本对象保持不变；PDF.js 负责前端逐页预览，
不需要网络请求。水印图层使用内置字体栅格化，原页面不会被整体栅格化。

### 3.5 关键设计决策

- **预览与导出分离**：预览用前端 Canvas 渲染低分辨率缩略图，导出用 Rust 全分辨率处理
- **水印参数统一结构**：前后端共享 `WatermarkConfig`，预设模板就是该结构体的 JSON 持久化
- **隐形水印独立开关**：可见/隐形可分别启用，隐形水印仅在导出时嵌入，预览不显示
- **HEIC/RAW 走 macOS 原生 ImageIO**：通过 `objc2` 调用系统框架，后续 Windows 端再补 `libraw`

## 4. 里程碑

| 里程碑 | 内容 | 验收 |
|---|---|---|
| M0 | 项目骨架，Tauri v2 + React 跑通，Universal Binary 编译成功 | `npm run tauri dev` 能打开窗口 |
| M1 | 文件加载 + 预览（JPG/PNG/HEIC/RAW/GIF） | 拖入文件能看到预览画布 |
| M2 | 可见水印全部参数 + 实时预览 | 调参数立即反映到画布 |
| M3 | 导出 + 去元数据 + 另存新文件 | 输出文件干净且无水印残留问题 |
| M4 | PDF 支持 | PDF 逐页加水印并可导出 |
| M5 | 隐形水印嵌入 + 提取验证 | 裁剪/重压缩后仍可提取 |
| M6 | 预设模板 CRUD | 保存后重启应用仍可加载 |
| M7 | 打磨、签名、公证 | 可分发 DMG |
| M8 | Android 支持 | `npm run tauri android build` 生成 APK/AAB，实机可运行 |
| M9 | iOS 支持 | `npm run tauri ios build` 生成 IPA，TestFlight 可分发 |

## 5. 移动端构建配置

### 5.1 Android

- 配置文件：`src-tauri/tauri.android.conf.json`
- 图标：`src-tauri/icons/android/mipmap-*/ic_launcher.png`
- 权限：INTERNET、READ_EXTERNAL_STORAGE、WRITE_EXTERNAL_STORAGE、READ_MEDIA_IMAGES、READ_MEDIA_VIDEO
- 最低 SDK：24 (Android 7.0)
- 目标 SDK：34 (Android 14)
- 构建命令：`npm run tauri android build`

### 5.2 iOS

- 配置文件：`src-tauri/tauri.ios.conf.json`
- 图标：`src-tauri/icons/ios/Icon-*.png` (9 种尺寸)
- 启动屏：`src-tauri/gen/apple/ScorpionWatermark/Resources/LaunchScreen.storyboard`
- 最低版本：iOS 15.0
- 构建命令：`npm run tauri ios build`
- 权限：`NSPhotoLibraryUsageDescription`、`NSCameraUsageDescription`（Info.plist 已配置）

### 5.3 通用说明

- 移动端使用 Tauri v2 的 `mobile_entry_point`，入口在 `src-tauri/src/lib.rs`
- 前端通过 `window.innerWidth < 768` 检测移动端，渲染自适应布局（`src/App.tsx`）
- 图片选择使用统一接口 `pick_image`（`src-tauri/src/commands/image_picker.rs`），支持 Gallery/Camera/File 三种来源
- iOS 需在 `build.rs` 链接 PhotosUI、Photos、UIKit、MobileCoreServices 框架
- 开发模式：`npm run tauri ios dev -- "iPhone 16"`（指定模拟器设备）

### 5.4 图片选择与导出关键修复

- **EXIF 方向自动纠正**：`src-tauri/src/core/image_loader.rs` 读取 JPEG EXIF Orientation 标签并自动旋转，解决竖拍图片横向显示问题
- **iOS PDF 文件读取**：文件选择使用原生 `UIDocumentPicker`，包括 PDF 类型；在 security-scoped 授权有效期间将所选文件复制到应用临时目录，避免原始 Downloads URL 在选择器关闭后不可访问
- **文件 URL 规范化**：预览读取与导出均将 `file://` URL 和百分号编码路径转换为本地文件路径
- **自定义文件名**：用户在保存对话框中修改的文件名会被保留，仅强制扩展名匹配输出格式
- **Config 字段完整性**：导出时显式传递 `{ visible, invisible, output }` 三个字段，修复 "missing field 'visible'" 错误

### 5.5 移动端验证状态（2026-12-02）

- Android：Pixel 7 / API 34 最终调试版已构建、安装并启动；PDF 页面保留由 Rust 单测验证，移动端完整 PDF 流程待用最终矢量渲染器复测；实体设备及最低 API 24 未验证
- iOS：iPhone 16 Pro / iOS 18.3.1 最终模拟器构建、安装、启动通过；PDF 文件路径修复已构建，应用内 PDF 全流程待复测
