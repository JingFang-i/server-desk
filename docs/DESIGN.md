---
version: alpha
name: ServerDesk
description: 深色桌面运维工作台，围绕服务器、审批和审计组织日常操作。
colors:
  background: "#10151f"
  sidebar: "#121925"
  surface: "#171f2d"
  popover: "#202c3e"
  border: "#2a3649"
  text: "#f0f5ff"
  muted: "#99abc3"
  primary: "#78bdff"
  primary-hover: "#9acfff"
  primary-pressed: "#60a8ee"
  success: "#5bdab1"
  warning: "#f7c371"
  danger: "#ff929b"
typography:
  sans:
    fontFamily: '-apple-system, BlinkMacSystemFont, "Segoe UI", "PingFang SC", "Hiragino Sans GB", "Microsoft YaHei", "Noto Sans CJK SC", sans-serif'
  mono:
    fontFamily: "ui-monospace, Menlo, Consolas, monospace"
rounded:
  control: "7px"
  panel: "12px"
spacing:
  page-padding: "18px 22px"
  panel-gap: "16px"
---

# ServerDesk 设计规范

## Overview

服务器资产管理员在本地窗口完成连接、文件传输、AI 审批和审计。主窗口采用深石板蓝工作台，简体中文字采用系统字体。底部活动栏显示最近一次 AI 操作、在途数量和待审批提示，可直接跳到审批或审计页面。独立悬浮窗在主窗口收起后继续显示活动。

运行时以 [styles.css](../apps/desktop/src/styles.css) 为准。背景、面板、浮层、文字、强调色和状态色分别对应 `--canvas`、`--surface`、`--popover`、`--text`、`--accent`、`--success`、`--warning` 与 `--danger`。App 从这些变量读取 Naive UI 主题值。Tauri 启动窗口的底色与 CSS 的 `--canvas` 对齐。

## Colors

冰蓝用于主操作、选中和焦点。绿色表示已连接或成功，琥珀色表示待处理，红色表示失败或危险操作。状态都带可识别的文字。工具区与数据面板用色调和细边框区分。

## Typography

页面标题承载导航层级。主机地址、命令、活动标识与倒计时使用等宽字体。长名称和备注允许折行，表格里的长内容可以在详情里完整阅读。

## Layout

应用壳按侧栏、页头、工作区和底部活动轨道布局。窗口宽度不超过 1020 px 时，侧栏收为图标列。900 × 600 px 仍需显示连接与审批入口。服务器资产树和详情独立滚动，切换资产后详情从顶部显示。名称与主机地址在树内分两行显示。连接状态与当前可用操作放在详情顶部。新增与编辑弹窗的字段区独立滚动，底部保留测试、取消和保存操作。设置和备份随工作区滚动。

## Elevation & Depth

内容面板使用边框和色调区分。弹层沿用 Naive UI 的遮罩与焦点处理。锁屏、首次添加和服务器详情复用本地矢量机架图。详情机架指示灯与状态文字使用相同的连接状态，锁屏和首次添加时不展示任何资产数据。

## Shapes

面板使用 12 px 圆角，主要控件使用 7 px 圆角。状态点与计数角标保留圆形语义。

## Components

Naive UI 提供输入、下拉、消息、对话框、表格和抽屉。普通动作使用标准按钮，当前主操作突出显示。悬停和键盘聚焦都可辨识。连接和批准依赖实际返回值。危险确认写清目标与后果。

图标使用 Ionicons 线性样式。折叠导航保留可读名称和提示。活动栏的状态转换和连接成功反馈在短时内完成。动画遵循系统减少动态效果设置，空闲的活动轨道保持静止。

## AI 实时活动悬浮窗

展开时使用 216 × 156 逻辑像素。上方是海港与骑车的鹈鹕，下方固定显示状态与当前操作。夜间停靠表示待命，白天骑行表示任务执行中，黄昏接听电话表示等待审批。最后 20 秒倒计时转红。系统开启减少动态效果时保留场景、文字和状态图标，停用循环动画。

连接时鹈鹕戴耳麦，车后天线显示连接状态。执行命令和观测时车后显示终端和波形。文件传输时鹈鹕叼起信封，箭头区分上传和下载。成功时挥翅，异常时出现警示。保险库锁定后包上显示锁。

靠边时缩成 48 × 52 的鹈鹕头像，角标优先显示待审批数，其次显示未读异常数或在途数。近期活动在原窗口内打开，允许滚动和展开详情。用户可独立调整整个窗口的不透明度和置顶层级，鼠标移入或用键盘聚焦时恢复清晰。设置页用棋盘格预览透明度。交互验收见 [R15 悬浮窗](r15-acceptance.md) 和 [R16 窗口联动](r16-acceptance.md)。

## Do's and Don'ts

- 优先把当前任务下一步放在用户看得到的位置。
- 用文本说明状态与结果，颜色和动效用来辅助识别。
- 将视觉表达集中在状态变化上，运行中的长列表保持稳定。
