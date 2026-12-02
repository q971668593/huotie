# 活贴 · Huotie

> 极简桌面任务贴纸 —— 快捷键随手记，屏幕右缘一瞥可见。
> A minimal desktop task sticker: capture tasks with one hotkey, glance at them on your screen edge.

![License](https://img.shields.io/badge/license-MIT-red)
![Platform](https://img.shields.io/badge/platform-Windows%20%7C%20macOS-blue)
![Tauri](https://img.shields.io/badge/built%20with-Tauri%202-orange)

## 这是什么 / What

微信群里老板说句话、同事丢个活，回一句「收到」转头就忘？活贴就是为这个场景生的：

- 按一下快捷键，弹出一个小输入框，写下任务回车即存
- 任务以一枚小胶囊贴在屏幕右缘，红色数字一目了然
- 鼠标悬停胶囊，面板丝滑滑出；完成哪条点 × 删除，5 秒内可撤销
- 不占地方、不占内存，开机自启，数据本地保存

## 功能 / Features

- **快捷捕捉**：全局热键呼出（默认 `Ctrl+B`，可自定义），Enter 保存、Esc 取消
- **右缘胶囊**：折叠时只是 36px 宽的小标记，列着任务序号徽章
- **丝滑展开**：悬停滑出完整面板，离开自动收回（纯 CSS 动画，零窗口闪烁）
- **自由拖动**：胶囊沿右缘上下拖，位置记住重启不丢；输入框可拖到屏幕任何位置
- **5 秒撤销**：删除任务后底部浮出撤销条，点错能反悔
- **开机自启**：设置里一键开关
- **本地存储**：任务存在 `app_data/tasks.json`，重启不丢，拷走即迁移
- **跨平台**：Windows 开箱即用；macOS 需自行编译（`npm run build:app`）

## 安装 / Install

到 [Releases](https://github.com/q971668593/huotie/releases) 下载 `活贴_x.x.x_x64-setup.exe`（约 1.1MB），双击安装即可。

## 自己编译 / Build from source

需要 Node.js 18+ 和 Rust 工具链：

```bash
git clone https://github.com/q971668593/huotie.git
cd huotie
npm install
npm run build:app
```

产物在 `src-tauri/target/release/bundle/`。

开发调试：

```bash
npm run dev        # 起 vite
npm run dev:app    # 另开终端,起 tauri 开发窗口
```

## 技术栈 / Tech

Tauri 2 (Rust) + Vite + 原生 TypeScript。三窗口架构：

- **sticker**：右缘胶囊，恒 40px 宽永不 resize
- **panel**：任务面板，按需显示、CSS 滑入滑出
- **quickinput**：快捷输入窗，按需创建用完销毁

界面为极简白风格，`#FF4444` 红色点缀。

## 数据 / Data

- 任务：`%APPDATA%/com.huotie.desktop/tasks.json`
- 设置：`%APPDATA%/com.huotie.desktop/settings.json`（快捷键、自启、贴纸位置）

## License

MIT
