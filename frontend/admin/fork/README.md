# fork 生成客户端（admin/fork）

这里不是上游前端快照，也不进三份 `<frontend>.MANIFEST.sha256` 门。它是从
**fork 契约树**（`backend/apps/admin/api/fork/protos/`）生成的 TypeScript 客户端，
供 fork 自有页面/构建层消费；三棵冻结快照保持上游字节不变。

## 产物

```
generated/<proto package 路径>/index.ts
```

当前 fork 模块：

- `generated/notice/service/v1/index.ts` —— `NoticeService`（5 条路由，
  `/template/v1/notices`），由 `protoc-gen-typescript-http` 生成。

每个 proto package 一个自包含文件：导出 `ClientTransport` / `NoticeService` /
`createNoticeServiceClient` / `Notice` 等类型与 `ApiClient` 聚合类。

## 重新生成

工具版本钉在 `backend/apps/admin/api/codegen-tools.env`（buf + 两个官方
Go 插件，需在 PATH）：

```shell
bash backend/apps/admin/api/gen-artifacts.sh ts          # 写入本目录
bash backend/apps/admin/api/gen-artifacts.sh ts --check  # 生成到临时目录逐字节比对
```

`ts --check` 同时会把 admin face 重新生成到临时目录，校验三棵上游快照的
`admin/service/v1/index.ts` 仍是当前契约的兼容子集（只读，不覆盖快照）。
CI 的 `codegen` job 跑同一个 `--check`。

**不要手改 `generated/` 下的文件**：生成器会整目录覆盖，CI 的逐字节门也会
抓住漂移。新增 fork 模块只需在 `api/fork/protos/` 下落契约树后重跑脚本。

## 使用

生成的客户端只依赖 `ClientTransport` 接口，不绑定 HTTP 实现。宿主应用自己
提供 transport（与冻结快照的 `requestApi` 适配器同形即可），例如：

```ts
import {
  createNoticeServiceClient,
  type ClientTransport,
} from '@/fork/generated/notice/service/v1';

const noticeService = createNoticeServiceClient(transport);
const page = await noticeService.List({ page: 1, pageSize: 10 });
```

`List` 的 `pagination_PagingRequest` 与 admin 客户端的同名类型**结构相同但
类型标识不同**；结构赋值兼容，直接传对象即可。

## 与 admin 客户端并存

fork 生成文件与 admin 快照的生成客户端各自导出一套同名符号：
`ClientTransport`、`ApiClient`、`createApiClient`、`pagination_*` 等。因此：

- 显式导入需要的符号，不要 `export *` 同时转出两个文件；
- 需要两套客户端时用命名空间隔离，例如
  `import * as forkNotice from '@/fork/generated/notice/service/v1'`；
- transport 对象可以共用（接口形状一致），客户端实例不要混用。

## 路由与文档

- 后端路由由同一份 fork 契约生成，挂载在 `business-surface` 路由包；
- 模块的 OpenAPI 文档面由 `gen-artifacts.sh openapi` 生成到
  `backend/apps/admin/assets/fork/<root>.openapi.yaml`，经模块 `extras`
  挂在 `/template/*`（Swagger UI / Redoc），与 admin 的 `/q/*` 分开；
- `sys_apis` 仍由模块种子从生成的 `ROUTES` 表登记，不从 OpenAPI 资产同步。
