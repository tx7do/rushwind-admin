# RushWind 品牌覆写层

`sync-frontend.sh <frontend>` 每次从上游整树同步后，会执行本目录的
`apply-brand.sh <frontend> <dst>` 为快照打 RushWind 品牌覆写。**品牌覆写是快照
唯一被允许的对上游偏离**，按前端分包：`overlay/<frontend>/` 整树覆盖 +
`apply-brand.sh` 内按前端声明的文案替换表。新增前端 = 新建 `overlay/<前端名>/`
（路径结构镜像该前端的快照内布局）+ 替换表加一个 case 分支，并在本 README 登记。

## React 版（overlay/react/）

| 内容 | 覆写方式 |
|------|---------|
| `public/logo.png`（200×200，品牌蓝徽章版 R 标） | `overlay/react/` 整文件覆盖；**程序化生成**：`tools/make-logo.py`（复用 `make-favicon.py` 同一几何源，PIL+numpy 按 docs/brand/rushwind-icon.svg 复绘）。设计要点：完整徽章构图（#1978F3→#0450C2 对角渐变圆角底 + 白色螺旋 R + 双道风线），徽章即画框不做裁切；预乘 alpha 降采样（透明边不吃底色杂边）；每档输出断言四角 alpha=0 且透明像素 RGB=0（圆角四角在深浅底上都干净）。几何改动只改 `make-favicon.py`，重跑 `python tools/make-logo.py` 重生成（顺带输出 `tools/logo-preview.png` 深浅底预览） |
| `public/favicon.ico`（16/32/48 三档） | `overlay/react/` 整文件覆盖；**程序化生成**：`tools/make-favicon.py`（几何源 docs/brand/rushwind-icon-favicon.svg：徽章版、无风线、笔画加粗、圆角半径加大、整体左移光学居中）。设计要点：与旧版"去徽章"路线相反，新标以徽章直接示人；圆角四角全透明且无 RGB 杂边（断言钉死，脚本注释里有历史杂边成因）；描边用圆盘并集绘制（PIL 逐段矩形拼宽线会在曲线处掉 1px 碎屑，已弃用）。改几何后 `python tools/make-favicon.py` 重生成（顺带输出 `tools/favicon-preview.png` 深浅底预览） |
| `src/layouts/UserLayout/components/SloganIcon.tsx`（登录页品牌插画） | `overlay/react/` 整文件覆盖（v3：新标几何——外层斜切主干（clip 斜切间隙）+ 内层螺旋回旋 + 双道风线，品牌蓝 #1978F3→#0450C2 渐变；能量流光沿两笔巡航、外层脉冲同受斜切裁剪；环流/彗星/轨道点/漂移风痕/尾羽阵风动效骨架沿用，配色随品牌蓝换血）。上游 2026-12 把该文件自 `src/components/bussiness/AuthLayout/icons/` 迁到 `src/layouts/UserLayout/components/`（AuthLayout 目录随之拆除），overlay 路径已跟随 |
| 品牌文案（系统名 / 版权 / meta / `VITE_APP_TITLE` 等） | `apply-brand.sh` react 分支内逐条显式 sed 替换 |

## Vue Element 版（overlay/vue-element/）

| 内容 | 覆写方式 |
|------|---------|
| `public/logo.png` / `public/favicon.ico` | `overlay/vue-element/` 整文件覆盖；与 React 版**共用同一套程序化生成资产**（`tools/make-*.py` 产物复制一份入本 overlay，几何改动仍只改 tools 后重生成、两处同步复制） |
| `src/pages/core/login/icons/slogan.vue`（登录页品牌插画） | `overlay/vue-element/` 整文件覆盖；React 版 SloganIcon 的 Vue SFC 移植（同一套新标几何与动效，样式走 SFC scoped，`rw-` 前缀防碰撞），浮动动效仍由 login 页父级 `.slogan-icon` 提供 |
| 品牌文案（偏好配置系统名 / 登录页 headerTitle 与 brandTitle / 版权 / `VITE_APP_TITLE` / `VITE_APP_NAMESPACE` / `APP_PREFIX` / 样式注入 id / CSP meta name） | `apply-brand.sh` vue-element 分支内逐条显式 sed 替换 |

## Vue Vben 版（overlay/vue-vben/，vben5 单包结构）

上游自 monorepo（apps/packages/internal）重构为单包（src/ + framework/ + build-config）后，
overlay 与替换表路径随之上移；旧 monorepo 路径（packages/@core、apps/admin 等）作废。

| 内容 | 覆写方式 |
|------|---------|
| `public/logo.png` / `favicon.ico` / `pwa-icon-192.png` / `pwa-icon-512.png` | `overlay/vue-vben/` 整文件覆盖；logo/favicon 与另两版共用同一套生成资产，PWA 两档由 `tools/make-pwa-icons.py` 程序化生成（同一几何源）。单包结构下 public 在仓库根 **public/**，overlay 路径必须镜像之 |
| `framework/effects/layouts/authentication/icons/slogan.vue`（登录页品牌插画） | `overlay/vue-vben/` 整文件覆盖；与 vue-element 版**同一份** RushWind SFC（上游两版该文件字节相同） |
| 品牌文案（偏好默认值 companyName/companySiteLink / 版权组件默认值 / 构建产物 license 横幅 / `VITE_APP_TITLE` / `VITE_APP_NAMESPACE`） | `apply-brand.sh` vue-vben 分支内逐条显式 sed 替换；目标文件分别为 `framework/core/preferences/config.ts`、`framework/effects/layouts/basic/copyright/copyright.vue`、`build-config/vite-config/src/plugins/license.ts`、根 `.env`。monorepo 时代随偏好默认值一起替换的 vitest 测试快照（config.test.ts.snap）在上游单包重构中已不存在，替换表不再携带 |
| `src/locales/langs/{zh-CN,en-US}/authentication.json`（登录页标题与副标题） | `overlay/vue-vben/` 整文件覆盖。上游单包化时删掉了该词条文件，但 `src/layouts/auth.vue` 仍在取 `authentication.pageTitle` / `authentication.pageDesc`，两个 key 双双悬空（`pageDesc` 从未有过词条）；overlay 在这里同时补齐两端语言 |

## tools/ 生成脚本

- `make-favicon.py` —— 几何**单一源**：徽章与白笔画的程序化栅格化引擎
  （4× 超采样、圆盘并集描边、预乘 alpha 降采样、四角 alpha=0 断言），
  含全量标（FULL）与 favicon 变体（FAVICON）两套构图参数。
- `make-logo.py` / `make-pwa-icons.py` —— 消费单一源，产出侧边栏 logo
  （200px）与 vben PWA 图标（192/512）。
- `export-rushwind-logo.py` —— 家族铺开出口：把母版 SVG 与 PNG 全套
  （icon-512/192、favicon-{48,32,16}、apple-touch-180、icon-512-cropped）
  一键导出到 rushwind 框架仓 `assets/logo/`，并生成 light/mono/mono-inverse
  与两份 lockup 的 SVG 变体（框架仓 README 有登记）。

## 刻意**不替换**的

- `GOWIND_CRYPTO_KEY` 环境变量名（各前端生成客户端）——功能性标识符，
  与后端配置对齐，非品牌语义；生成客户端本身是字节契约面。
- `.env.production` / `.env.development` 的演示端点（`*.demo.admin.gowind.cloud`）——
  部署端点，按实际部署填写；vue-element 的 `.env.development` 里它们只是注释示例。
- `package.json` 的 `name` 字段（react 为上游模板名 `ant-design-pro`，vue-element
  为 `go-wind-vue3-element-admin`）——包管理内部标识，不出现在任何用户可见面。

## 门禁语义（sync-frontend.sh 双清单）

- `<frontend>.MANIFEST.sha256` —— 快照**最终态**（含品牌覆写）的字节清单，
  防手改门，CI 跑（react 与 vue-element 各一道）。
- `<frontend>.UPSTREAM.sha256` —— 上游原始树的字节清单，漂移检测基线：上游有变更时
  `sync-frontend.sh <frontend> --check` 报 exit 2，重跑
  `sync-frontend.sh <frontend>`（同步 + 覆写 + 重建双清单）显式接受。
