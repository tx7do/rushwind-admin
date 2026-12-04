# 第 10 章 日志与可观测

> 前置：[02 从零跑起来](./02-get-it-running.md)（你有一个能登录的本地环境）、[08 部署上线](./08-deployment.md)（知道进程怎么起、配置怎么来）。读完你会知道：运行日志从哪来、怎么在 `logger.yaml` 里组合多路输出（stdout/stderr/文件/数据库/fluent/HTTP）、怎么按 target 过滤、怎么用一个请求 ID 串起访问行/审计表/策略评估表、生产怎么收与告警，以及 SSE、任务队列、panic 的盲区在哪。
>
> 本章讲**运行日志**。六类**审计日志**是另一套系统（写库），见[第 7 章](./07-audit-compliance.md)；两套的关联方式在本章 §6。

## 1. 先看三条日志

沿用第 2 章的环境变量（数据库/Redis 地址已导出），在 `backend/` 下起服务：

```bash
cd backend
RUST_LOG=info cargo run -p admin
```

启动阶段先看到迁移与播种的 SQL 面：

```text
2026-12-03T08:00:01.120345Z  INFO rushwind.admin.migrate: applied m20260101_000001_init
2026-12-03T08:00:01.240981Z  INFO sqlx::query: summary="SELECT COUNT(*) FROM …" db.statement="\n\nSELECT COUNT(*) FROM sys_menus\n" rows_affected=0 rows_returned=1 elapsed=1.2ms elapsed_secs=0.0012
```

服务起来后打一个免鉴权请求（另开一个终端）：

```bash
curl -s -H 'x-request-id: demo-1' http://127.0.0.1:7788/admin/v1/captcha > /dev/null
```

后端 stdout 多一行访问日志：

```text
2026-12-03T08:02:10.554013Z  INFO request{http.method=GET http.path=/admin/v1/captcha http.request_id="demo-1" http.status=200 http.latency_ms=4}: rushwind.http: request handled
```

三条观察，后面都会展开：

1. 时间戳是 **UTC**；target（`rushwind.admin.migrate` / `sqlx::query` / `rushwind.http`）是你过滤日志的唯一稳定抓手；
2. 访问行的字段在 `request{…}` 里，**状态和耗时是响应返回后补记的**；
3. 你传的 `x-request-id` 原样进了 `http.request_id`，并会回写到响应头。

这是**默认形态**：`logger.yaml` 缺失/只有 stdout 时与历史行为完全一致。下一节把它扩成多路。

## 2. 订阅者与多路装配

框架各层（HTTP edge、panic reporter、生命周期）只 `tracing::…!` 发事件，**从不安装订阅者**。装订阅者是应用入口的唯一职责：

```rust
// apps/admin/src/main.rs
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // init_logging 只做两行：定位 configs/logger.yaml，交给框架日志门面。
    let mut logging_guard = init_logging()?;
    let result = run(&mut logging_guard).await;
    logging_guard.shutdown().await;               // 排空插件队列 + 冲刷 guard
    result
}
```

`init_logging` 实现只有一句 `rushwind_bootstrap::logging::init_from_file(path)?`。日志子系统在**框架仓**，不在应用层：

| 层 | 作用 |
|---|---|
| `rushwind-logging` | 契约 + 运行时：一个 `Registry` 订阅者骨架、`EnvFilter`（`RUST_LOG` 总闸）、`kind` 插件注册表、事件+span 字段捕获、`Logging::{start,shutdown}` |
| `rushwind-logging-stdout` | 插件 `stdout`/`stderr`：text/json、`tracing-appender` 非阻塞 |
| `rushwind-logging-file` | 插件 `file`：滚动文件（minutely/hourly/daily/never + max_files + 可选 max_size_mb 分片） |
| `rushwind-logging-database` | 插件 `database`：有界队列 → 批量 INSERT；start 时自动建表，可选 retention_days 保留期清理 |
| `rushwind-logging-fluent` | 插件 `fluent`：TCP MessagePack forward |
| `rushwind-logging-http` | 插件 `http`：批量 JSON 数组 POST |
| `rushwind-logging-syslog` / `-loki` / `-otlp` / `-journald` / `-redis` / `-memory` / `-archive` / `-nats` / `-kafka` / `-amqp` / `-pulsar` / `-eventlog` / `-governor` / `-null` | 特殊 sink：RFC5424、Loki push、OTLP/HTTP logs、journald（Unix）、Redis Streams、ring buffer、压缩归档、NATS、Kafka/AMQP/Pulsar（复用框架 broker 引擎）、Windows Event Log（Windows）、采样/限流装饰器、丢弃 |
| `rushwind-bootstrap` | `logging-*` feature 选择内置插件并构建默认 registry；`init_from_file` / `init_with` 门面 |

**插件化**：每种 sink 是独立 crate，实现 `rushwind_logging::LogPlugin`（`kind` + `build` → layer + 可选 `PluginHandle`）；`rushwind-bootstrap` 的 `logging-all` feature 把全部内置插件装进默认 registry。第三方 sink 用自己的 crate 实现 `LogPlugin`，再用 `init_with(config, registry)` 组合，应用不需要改核心。详见框架仓 `docs/logging.md`。

**为什么必须最先装**：没有订阅者时所有 `tracing` 调用是 no-op，依赖故障只剩 10 秒超时、没有一行日志。但 panic 汇报更晚——`panic_reporting` 钩子在 `Bootstrap::build()` 末尾才插上，**装配期**（配置加载、DB/Redis 连接、迁移、种子）的 panic 只有 stderr 的 std 默认输出，没有 `rushwind.panic` 行。

非阻塞是所有 sink 的共同契约：

- stdout/stderr/file 用 `tracing-appender` 的写线程（12.8 万行缓冲，满则丢弃）；
- database/fluent/http 用**有界 mpsc**，`try_send` 满即丢；writer 失败重试/重连后丢弃，绝不反压请求；
- 正常关停 `Logging::shutdown` 先停网络 writer（每路 ≤2s，尽力排空），再 drop guard 冲刷 stdout/stderr/file。

## 3. 多路输出：`logger.yaml`

文件在 `backend/apps/admin/configs/logger.yaml`（运行时读盘；`RUSHWIND_CONFIG_DIR` 权威）。默认只启用 stdout，其余块是注释示例。完整形状：

```yaml
logger:
  outputs:
    - kind: stdout          # stdout | stderr | file | database | fluent | http
      level: info           # trace|debug|info|warn|error|off
      format: text          # text | json
      ansi: false
    # - kind: stderr
    #   level: warn
    # - kind: file
    #   level: info
    #   format: json
    #   dir: ./logs
    #   filename_prefix: admin
    #   filename_suffix: .log
    #   rotation: daily       # minutely | hourly | daily | never
    #   max_files: 14
    #   max_size_mb: 100      # 可选：同一时间键内按大小切分
    # - kind: database
    #   level: warn
    #   table: sys_runtime_logs
    #   auto_create: true
    #   queue_capacity: 8192
    #   batch_size: 100
    #   flush_interval: 1s
    #   retention_days: 30    # 可选：周期清理更早的行
    #   retention_interval: 1h
    # - kind: fluent
    #   level: info
    #   endpoint: "tcp://127.0.0.1:24224"
    #   tag: rushwind.admin
    # - kind: http
    #   level: warn
    #   endpoint: "https://collector.example/ingest"
    #   headers:
    #     Authorization: "Bearer <token>"
    #   batch_size: 50
    #   flush_interval: 2s
    #   timeout: 5s
```

规则与边界：

- **热更新**：每路 `level`/`exclude_targets` 改 `logger.yaml` 即生效（默认 5s 轮询，`reload_interval: 0s` 关闭）；sink 拓扑改动仍需重启；
- **可组合**：任意多路同时输出；同一 `kind` 可声明多路（各自建 sink），但 stdout/stderr 重复通常无意义、database 重复会写同一张表，建议各最多一份；file/fluent/http 可多份。
- **level 只收紧**：`RUST_LOG` 是总闸；`RUST_LOG=info` 时某路写 `debug` 也看不到 debug。
- **失败只降级这一路**：database 连不上/`auto_create: false` 且表不存在 → stderr 一行 `[rushwind.logging] sink disabled: …`，其他路继续；fluent/http 断线 → 重连/重试一次后丢弃。
- **database 建议 `level: warn`**：access 行是每请求一行，info 级入库增长很快。
- **database 硬性排除 `sqlx` target**：DB writer 用独立连接（`sqlx_logging(false)`），日志 INSERT 不会递归成新日志。
- 文件目录相对进程 cwd；轮转/保留由该路自带，其余路交给部署侧。

### 3.1 实验：加一路文件

把 `logger.yaml` 的 file 块取消注释（保留 stdout 块），重启：

```bash
RUST_LOG=info cargo run -p admin
curl -s -H 'x-request-id: file-demo' http://127.0.0.1:7788/admin/v1/captcha > /dev/null
ls logs/ && tail -n 3 logs/admin.*.log
```

你会看到同一条访问行同时落在 stdout 与文件；文件是 JSON 时每行一个对象（含 `request` span 字段）。`max_files` 只影响轮转后的旧文件保留数；`max_size_mb` 开启后同一时间键内会出现 `admin.<日期>.001.log` 这类分片。

### 3.2 实验：database 一路

在 `logger.yaml` 启用 database 输出（含 `table: sys_runtime_logs`、`auto_create: true`）：

```yaml
    - kind: database
      level: warn
      table: sys_runtime_logs
      auto_create: true
      batch_size: 100
      flush_interval: 1s
```

重启时 database 插件在 `start` 自动建表（`sys_runtime_logs` + 索引，`auto_create: true`）。然后触发一个 5xx 或 warn（例如停掉 Redis 打一次会话校验），再查：

```sql
SELECT created_at, level, target, message, request_id, fields
FROM sys_runtime_logs ORDER BY id DESC LIMIT 10;
```

`request_id` 从访问 span 的 `http.request_id`（或事件字段 `request_id`）提取；`fields` 是事件字段 + 父 span 字段的 JSON。确认表里**没有 `target='sqlx::query'` 的行**——那是递归保护在生效。

需要自动清理时加 `retention_days: 30`（可选 `retention_interval: 1h`）：插件在 `start` 后立即清理一次，之后按 `created_at` 每批 1 万行删除更早的行；写路径不受影响。

如果 `auto_create: false` 且表不存在，启动后 stderr 会有一行 `[rushwind.logging] sink disabled: table ... is missing…`，stdout/file 照常工作。

### 3.3 fluent 与 http

- **fluent**：本地起一个 Fluentd（或任何接收 forward 协议的 collector），`endpoint: tcp://127.0.0.1:24224`；每行是 `[tag, unix_seconds, record]` 的 MessagePack。
- **http**：指向任意接收 JSON 数组的 collector/webhook；云厂商（阿里云 SLS、腾讯云 CLS 等）用其官方 collector、Vector 或 Fluent Bit 桥接，本应用不内置厂商签名 SDK。
- 两者失败都不阻塞请求；首次队列丢弃/连接失败会在 stderr 留一行限频提示。

## 4. 事件面速查

### 4.1 框架三条 target

| target | 级别 | 什么时候出现 | 关键字段 |
|---|---|---|---|
| `rushwind.http` | INFO | 每个 REST 请求响应返回后（含 4xx/5xx、CORS 预检） | `http.method/path/request_id/status/latency_ms` |
| `rushwind.panic` | ERROR | 任意线程 panic（首次汇报在装配完成后才可用） | `message/sequence/location/thread/context` |
| `rushwind.bootstrap` | ERROR | 生命周期**非协作**结束（绑定失败/teardown 超时/panicked server） | `error` |

三个容易误判的点：

- **SSE、任务 worker、cron 没有访问行**——它们不走 HTTP edge。它们的运行日志只有应用自己发的事件（§4.2）与 panic 汇报。
- **panic 的请求没有访问行**：层序是 `request-id → recovery → logging → cors → timeout → 路由`；panic 从 `logging` 的未来里 unwind 出去，事件来不及发，外层 `recovery` 接住回 `500 INTERNAL_PANIC`。看到客户端 500 而访问日志缺行，先 grep `rushwind.panic` 的 `request_id`。
- **优雅关停没有日志行**：`run_logged` 只在非协作结束时发 `rushwind.bootstrap`；没有退出行不等于异常。同理，**启动也没有 "listening" 行**，探活用 `curl /healthz`（server.yaml 的 health 挂载；备选仍可打业务免鉴权端点）。

### 4.2 应用 target（排障先看哪张表）

| target | 级别 | 消息锚点 | 含义 |
|---|---|---|---|
| `rushwind.admin.migrate` | INFO/ERROR | `applied <name>`、`migrate failed right after <last>` | 迁移逐步应用；失败行点名上一条成功的迁移 |
| `rushwind.admin.config` | WARN | `optional config file unreadable` | 可选配置文件读不了，已兜底 |
| `rushwind.admin.authz` | INFO | `policy snapshot reloaded`（`engine/rules/subjects`） | 非 noop 引擎的策略装载；计数为 0 先查角色绑定 |
| `rushwind.admin.error` | WARN(≥500)/DEBUG(4xx) | `error envelope raised`（`status/reason/message`） | 错误信封汇聚点：5xx 该告警，4xx 默认不可见 |
| `rushwind.admin.audit` | WARN | `login audit insert failed (best-effort skipped)` 等四族 | 审计写库失败**不影响请求**；审计缺行先看这里 |
| `rushwind.admin.redis` | WARN | `… failed (fail-closed)` / `(fail-open)` | 会话白名单失败=拒；黑名单/限流计数失败=放 |
| `rushwind.admin.scheduler` | INFO/WARN | `tenant_expiry_scan finished`、`stub executor fired`、`queue poll error`、`unknown task type` | 任务 worker/cron；DB 故障时 `queue poll error` 会持续刷 |
| `rushwind.admin.mfa` | INFO | `admin reset mfa for user` | 管理员重置他人 MFA 的留痕 |
| `rushwind.admin.{sso,notify,print,ai_revision,bi_revision}` | WARN | 各服务 best-effort 失败（见参考层清单） | 单点失败，不阻断主流程 |

未写 target 的事件落在模块路径（crate 名起头）：`main.rs` 的开发私钥告警 target 是 `admin`，若干服务的告警是 `admin::admin::services::…`。要按模块静音就用模块路径前缀。

### 4.3 SQL 面

应用打开 `sqlx_logging(true)`，并沿用 sea-orm 的默认语句级别 **Info**——所以默认 `RUST_LOG=info` 下**每条 SQL 一行**，target `sqlx::query`。字段：`summary`（前 4 个词）、`db.statement`（完整 SQL，换行转义成 `\n`，仍是单行）、`rows_affected/rows_returned`、`elapsed/elapsed_secs`。慢语句（sqlx 默认 ≥1s）升级为 **WARN**，消息 `slow statement: execution time exceeded alert threshold`。

后果主要是**量**：日志条数按查询数放大（一条列表请求可能几十行）。**绑定参数不打印**，但 SQL 文本里的字面量/表名/列名都在；日志按敏感数据管理。database 这一路**永远不写 `sqlx` 事件**（硬性排除）。

生产基线建议 `RUST_LOG=info,sqlx=warn`：保留访问行、应用 info/warn 与慢语句告警，去掉逐语句洪水。

## 5. 跟着一次请求走

### 5.1 200：访问行

```bash
curl -i -H 'x-request-id: demo-1' http://127.0.0.1:7788/admin/v1/captcha
```

- 响应头包含 `X-Request-ID: demo-1`（CORS 默认 expose 该头，浏览器也能读）；
- 访问行 `http.request_id="demo-1"`、`http.status=200`、`http.latency_ms=…`；
- 若这次请求命中 DB，你还会看到若干 `sqlx::query` 行（同一终端里紧邻）。

入口没带 `x-request-id` 时，框架现生成 32 位 hex 并写回响应头——这就是"用户报障时让他把响应头/页面网络面板里的 X-Request-ID 发来"的依据。

### 5.2 4xx / 5xx：信封行

4xx（如未带令牌）默认**只有访问行**（`rushwind.admin.error` 的 4xx 是 DEBUG）：

```bash
curl -i http://127.0.0.1:7788/admin/v1/users      # 401
# 访问行 http.status=401；无 error 行（除非 RUST_LOG 开到 debug）
```

5xx 会多一行 WARN：

```text
WARN rushwind.admin.error: error envelope raised status=500 reason=... message=...
```

### 5.3 三个 ID 的 seam（排障最容易踩的坑）

同一请求在三个地方可能留下**三个不同的 ID**：

| 位置 | 取值链 | 落在哪 |
|---|---|---|
| 访问行 `http.request_id` | 入站 `x-request-id`，否则现生成 | 响应头 `X-Request-ID`；database 行 `request_id` 列 |
| 审计表 `request_id` | `x-request-id` → `x-correlation-id` → `x-fc-request-id` → uuid v4 | 登录/API/操作/权限四张审计表（`audit.rs:149`） |
| 策略评估表 `trace_id` | `traceparent` 的 trace-id → `x-request-id` → 空 | `sys_policy_evaluation_logs.trace_id` |

所以：入口只传 `x-correlation-id` 时，访问行是现生成的 A、审计行是 C、策略评估为空——三处对不上不是 bug，是取值链不同。**要让三处可串，入口/网关必须注入 `x-request-id`**；只注入 `traceparent` 只能对齐策略评估。

审计写入是 best-effort：失败只落 `rushwind.admin.audit` 的 warn，请求照常成功。用 SQL 抽查一次（登录后）：

```sql
SELECT request_id, status, created_at
FROM sys_login_audit_logs ORDER BY id DESC LIMIT 5;
-- 与同期访问行的 http.request_id 对照；入口注入了 x-request-id 时应相等
```

### 5.4 panic：一行报告，没有访问行

panic 汇报的验证不需要真的把服务打崩——仓里已有测试范式：

```bash
cd backend
cargo test -p admin --test panic_500_simulation
```

它 `rushwind_panic::plug` 一个自定义 reporter 收 `PanicReport`，断言 HTTP panic 的 `context` 带 `method`/`path`/`request_id`，同时验证客户端拿到 `500 INTERNAL_PANIC`。运行期的线形状：

```text
ERROR rushwind.panic: panic captured message=boom: simulated handler panic sequence=0 location=src/...:12:5 thread=Some("tokio-runtime-worker") context=method=GET path=/... request_id=...
```

要点：stderr 还有一份 std 默认的 `thread '…' panicked at …`（`RUST_BACKTRACE` 只作用于这份）；`rushwind.panic` 事件会进所有启用的输出。panic 行**在 unwind 之前同步投递**（crash-flush），致命 panic 也能落出来。`context` 是空格连接的 `k=v` 串，没有上下文时为 `-`。

## 6. 过滤配方

| 目的 | 配置 |
|---|---|
| 本地默认（访问行 + 每条 SQL） | `RUST_LOG=info` |
| **生产推荐** | `RUST_LOG=info,sqlx=warn` |
| 极简（访问行 + 所有告警 + 慢 SQL） | `RUST_LOG=warn,rushwind.http=info` |
| 深挖 DB 面 | `RUST_LOG=info,sqlx=debug` |
| 关掉访问行，只留应用与告警 | `RUST_LOG=info,rushwind.http=off` |
| 静音某模块 | `RUST_LOG=info,admin::admin::services::ai_agent=off` |

注意：

- **每路 level 只收紧**：`RUST_LOG` 是总闸，logger.yaml 的 `level` 不能把总闸拦掉的级别放回来；
- **空串 `RUST_LOG=` 等于全关**（不是"只剩 error"）；非法指令整串回退 `info`；
- target 是朴素前缀：`sqlx=off` 覆盖 `sqlx::query`；别用 `rushwind=off`（会把 `rushwind.panic` 一起关）；
- 改 `RUST_LOG` 或 logger.yaml 都要重启（无热重载）。

验证过滤是否真的生效：改 `sqlx=warn` 后重启，随便打一个会查库的请求，逐语句 SQL 行应消失（慢语句仍可能在）；`sqlx=off` 则连慢语句一起关。

## 7. 给模块加一条日志

以 `apps/admin/src/modules/template/services.rs` 的 `create` 为例（示意，不在本章落地）：

```rust
let notice = notices::ActiveModel {
    tenant_id: Set(Some(payload.tenant_id)),
    title: Set(data.title.unwrap_or_default()),
    // ...
    ..Default::default()
}
.insert(&self.state.db)
.await
.map_err(db_err)?;
tracing::info!(
    target: "rushwind.template.notice",
    notice_id = notice.id,
    tenant_id = payload.tenant_id,
    "notice created"
);
```

约定：

- **target**：框架面保持 `rushwind.*`；应用面 `rushwind.admin.<area>`；业务模块 `rushwind.<module>.<area>`；
- **级别**：WARN=运维该看的失败（含 best-effort）；INFO=状态变化（创建/发布/任务完成）；DEBUG=排障细节（默认不可见）；热路径上只放 DEBUG；
- **内容**：消息是可 grep 的稳定锚点（英文，与现有日志一致）；变量走结构化字段，不拼进字符串；不放口令/token/请求体/个人数据；
- 不要自己装订阅者、不要 `println!`——一个进程一个订阅者，`println!` 绕过过滤与采集格式。

## 8. 生产：收、转、留、警

应用按 `logger.yaml` 输出；部署侧要回答四件事：

1. **谁接**：
   - stdout/stderr → Docker `--log-driver`/`docker logs`、systemd journald、K8s 容器日志 + 采集器；
   - file → 采集器读 `dir`（应用自带滚动与 `max_files`）；
   - database → 业务库的 `sys_runtime_logs`（建议独立保留策略/分区）；
   - fluent/http → Fluentd/collector/云厂商入口。
2. **谁轮转**：file 路自带；stdout/stderr 由 Docker `--log-opt max-size=… --log-opt max-file=…`、journald 配额或 logrotate（若重定向）负责。
3. **谁告警**（至少这几条）：

| 锚点 | 含义 |
|---|---|
| `rushwind.panic` | 进程内 panic；HTTP 场景伴随 500 且无访问行 |
| `rushwind.bootstrap` | 生命周期非协作结束，进程将退出 |
| `rushwind.admin.migrate` + `migrate failed right after` | 启动迁移失败 |
| `rushwind.admin.error` 且 `status>=500` | 服务端错误信封 |
| `rushwind.admin.redis` + `fail-closed` | Redis 故障导致会话校验拒绝（用户掉登录） |
| `rushwind.admin.audit` + `insert failed` | 审计缺行风险（合规） |
| `sqlx::query` + `slow statement` | 慢查询（默认 ≥1s） |
| `[rushwind.logging] … sink …`（stderr） | 某一路日志输出自身故障（限频 60s） |

4. **谁看**：日志访问按敏感数据控制（5xx 的 message、SQL 文本、panic 的 message——`String` payload 原样保留、database 的 `fields`）。

两个运行期事实：**丢弃是静默的**（非阻塞缓冲/有界队列满时直接丢；网络/DB sink 首次丢弃有 stderr 一行）；**stderr 与 stdout 是两份**（panic 时两处都有），建议同一管道收集并带流标记，否则会"缺一半"或"重复告警"。

## 9. 排障速查

| 症状 | 先查 | 处置 |
|---|---|---|
| 一行日志都没有 | `RUST_LOG` 是否为空串 / `off` / 全被指令关掉；stdout 是否有人排空 | 显式 `RUST_LOG=info` 重启；检查采集器 |
| logger.yaml 改了没生效 | 是否重启；文件是否读到（`RUSHWIND_CONFIG_DIR`） | 重启；检查配置目录解析 |
| 有 SQL，没有访问行 | `rushwind.http=off` 或被更高优先级的 target 指令关掉 | 去掉该指令；用 `warn,rushwind.http=info` 验证 |
| 客户端 500，访问日志无此行 | panic（unwind 掉了访问事件） | grep `rushwind.panic`，用同一 `request_id` 对 |
| 审计表缺行，请求却成功 | `rushwind.admin.audit` 的 `insert failed` | 修 DB 写入（best-effort 不阻断请求） |
| 访问行与审计行 ID 对不上 | 入口只传了 correlation/traceparent | 入口注入 `x-request-id`（§5.3） |
| SQL 日志太多 | 默认 SQL 级别是 Info | `RUST_LOG=info,sqlx=warn` |
| database 路没数据 | `[rushwind.logging] sink disabled…`；表是否存在；level 是否 warn 而事件全是 info | 开 auto_create 或预建表；调整 level；查 `sys_runtime_logs` |
| database 表里出现 `sqlx::query` 洪水 | 不应发生（硬排除）；检查是否绕过 crate 自建了 writer | 保持 database 层过滤 `sqlx`，不要用主池写日志 |
| panic 告警重复两份 | stderr 与 stdout 都被收 | 预期行为；按 target 去重或只对 stdout 告警 |
| 时间对不上本地时间 | 日志时间戳是 UTC | 换算或让采集器统一时区 |
| 以为服务没起来（没有启动行） | 本来就没有 "listening" 行 | 用 `curl /healthz` 探活 |
| 日志缺了一段时间 | 采集器/管道停摆或队列满触发丢弃 | 查 stdout 消费端与各 sink 的 stderr 限频提示 |

## 10. 本章小结

- 运行日志 = **一个 Registry 订阅者 + 多路输出**；`logger.yaml` 组合 stdout/stderr/file/database/fluent/http，缺失时保持 stdout 默认。
- stdout/stderr/file 非阻塞、支持 text/JSON；file 自带滚动；database/fluent/http 走有界队列、失败只降级这一路、绝不阻塞请求。
- database 写入 `sys_runtime_logs`（独立 logging-off 连接、硬排除 `sqlx`），建议 `level: warn`。
- 默认 `info` 会带出**每条 SQL**；生产用 `info,sqlx=warn`（或 `warn,rushwind.http=info`）。
- **访问行、审计行、策略评估行是三套取值链**；入口注入 `x-request-id` 才能串起来。
- panic 有一条结构化行（进各输出）+ std 默认行（stderr）；panic 的请求没有访问行。
- 没有 OTLP/trace 与启动宣告行；metrics（/metrics，含 sink 统计 gauge）与 health（/healthz、/readyz）已挂载；云厂商日志走 http webhook/collector 桥接。

**深读**：[进程日志与可观测边界](../logging.md)（多路配置、database 表结构、失败语义、边界与演进）；[第 7 章](./07-audit-compliance.md)（审计日志）；[第 8 章](./08-deployment.md)（部署与环境变量）。
