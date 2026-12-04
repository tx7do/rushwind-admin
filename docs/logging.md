# 进程日志与可观测边界（logging）

> 本文是**进程日志**的权威说明：订阅者怎么装、多路输出（stdout/stderr/file/database/fluent/http/syslog/loki/otlp/journald/redis/discard/memory/archive/nats/sampling/rate_limit）怎么配、事件面有哪些、`RUST_LOG` 怎么过滤、同一请求的关联 ID 在哪、生产怎么收与告警、当前**不**提供什么。
>
> 两套"日志"不要混：本文讲**运行日志**（给人看/给采集器收）；**审计日志**是六张业务表（登录/操作/API/数据访问/权限变更/策略评估），由审计中间件与 authz 评估器写库，见[教程第 7 章](./tutorial/07-audit-compliance.md)。
>
> 代码锚点基于当前 `main`（框架 rev `30cb44d`）。多路输出的实现全部在框架仓：`rushwind-logging`（订阅者骨架 + 插件契约 + 记录捕获）与 `rushwind-logging-{stdout,file,database,fluent,http,syslog,loki,otlp,journald,redis,memory,archive,nats,governor,null}`（sink 插件），由 `rushwind-bootstrap` 的 `logging-*` feature 装配；应用只负责读 `logger.yaml`、init、start、shutdown。框架 crate 的事件面在 `rushwind-http/src/logging.rs`、`rushwind-panic/src/lib.rs`、`rushwind-bootstrap/src/lib.rs`。
>
> **与 Go 参照的关系**：Go 的 `logger.yaml` 是**单选** `logger.type`（std/fluent/logrus/zap/aliyun/tencent/zerolog），仓里只编译了 `std`（stderr、text、Info、同步），没有 file 后端、没有数据库 sink。Rust 按采用者需求做成**多路可组合**超集：Go 的 `std` ↔ `stdout`/`stderr`，zap/zerolog 的文件 ↔ `file`，fluent ↔ `fluent`，aliyun/tencent ↔ `http`（官方 collector 桥接），`database` 是 Rust 扩展。

## 1. 全景：一条日志从产生到落地

```text
业务代码 tracing::info!/warn!         框架层事件（rushwind.http / panic / bootstrap）
        │                                        │
        └──────────────┬─────────────────────────┘
                       ▼
        tracing facade（调用点是 no-op，直到有订阅者）
                       ▼
   main.rs → rushwind_bootstrap::logging::init_from_file：一个 Registry 订阅者
   ├─ EnvFilter（RUST_LOG，总闸）
   ├─ stdout / stderr   fmt layer（text|json，非阻塞）
   ├─ file              fmt layer（text|json，非阻塞 + 时间滚动 + 大小切分）
   ├─ database          RecordLayer → 有界队列 → 批量 INSERT（可选保留期清理）
   ├─ fluent            RecordLayer → 有界队列 → TCP MessagePack
   └─ http              RecordLayer → 有界队列 → 批量 JSON POST
```

| 角色 | 谁负责 | 位置 |
|---|---|---|
| 发事件 | 框架层 + 应用代码 | 框架 crate；`apps/admin/src/admin/**` |
| 装订阅者 | 框架日志门面安装（应用只传配置文件） | `rushwind-bootstrap/src/logging.rs`；`apps/admin/src/main.rs`（`init_logging` 两行） |
| 多路配置 | `configs/logger.yaml`（运行时读盘，缺失=stdout） | 应用 `configs/` + 框架 `rushwind-logging/src/config.rs` |
| 过滤 | `RUST_LOG` 总闸 + 每路 `level` | 框架 `rushwind-logging/src/layer.rs` |
| 落地 | 各 sink 插件；非阻塞/有界队列 | 框架 `rushwind-logging-<sink>` crates |
| 保留/轮转/告警 | 文件路自带滚动；其余归部署侧 | 本文 §7 |

**框架各层只发事件**；日志子系统本身在框架仓（`rushwind-logging` + sink 插件 + bootstrap 门面），应用只调用 `init_from_file` / `start` / `shutdown`。没有这一步，所有 `tracing` 调用都落进 no-op：部署表现为"进程活着、一切安静"，依赖故障只剩 10 秒超时、没有一行日志。

## 2. 配置：`configs/logger.yaml`

文件可选：缺失时保持历史行为（**一个 stdout + text + info**）。存在但损坏 = 启动失败（不静默降级）。改动需重启（`RUST_LOG` 与 logger.yaml 都只在启动时读一次）。

```yaml
logger:
  outputs:
    - kind: stdout          # stdout | stderr | file | database | fluent | http
      level: info           # trace|debug|info|warn|error|off
      format: text          # text | json
      ansi: false
    - kind: stderr
      level: warn
    - kind: file
      level: info
      format: json
      dir: ./logs
      filename_prefix: admin
      filename_suffix: .log
      rotation: daily       # minutely | hourly | daily | never
      max_files: 14         # 0 非法；省略保留全部
      max_size_mb: 100      # 可选：同一时间键内按大小切分 .001/.002…
    - kind: database
      level: warn
      redact_fields: [password, token, authorization]
      table: sys_runtime_logs
      auto_create: true
      queue_capacity: 8192
      batch_size: 100
      flush_interval: 1s
      retention_days: 30    # 可选：按 created_at 周期分批清理
      retention_interval: 1h
    - kind: fluent
      level: info
      endpoint: "tcp://127.0.0.1:24224"
      tag: rushwind.admin
      queue_capacity: 8192
      reconnect_interval: 1s
    - kind: http
      level: warn
      endpoint: "https://collector.example/ingest"
      headers:
        Authorization: "Bearer <token>"
      batch_size: 50
      flush_interval: 2s
      timeout: 5s
      queue_capacity: 8192
```

规则：

- `outputs` 为空 / `logger` 缺节 → 归一为默认 stdout；
- 同一 `kind` 可声明多路（各自建独立 sink）；`stdout`/`stderr` 重复通常无意义，`database` 重复会写同一张表，建议各最多一份；file/fluent/http 可多份（双文件/双 webhook）；
- 每路 `level` 是**进一步收紧**，不能越过 `RUST_LOG`：`RUST_LOG=info` 时某路写 `debug` 也看不到 debug；
- `exclude_targets`（每路可选）按 target **前缀**排除；`database` 额外**硬性排除 `sqlx`**（防递归，见 §3.2）；
- `redact_fields`（每路可选）把同名字段值替换为 `[REDACTED]`：record sinks 入队前脱敏，stdout/file 的 text 用自定义 FormatFields、JSON 用 `RedactingJson` 事件格式化器（含 span/spans），只匹配顶层字段名，message 不脱敏；
- `label`（每路可选）是诊断与 `sink_stats()` 里的输出名，缺省等于 `kind`；同一 kind 多路时建议显式区分；
- 插件设置**拒绝未知键**：字段名拼错是启动错误，不再静默忽略；
- 文件目录相对进程 cwd（`./logs` 等），启动时创建；无法创建/滚动参数非法 = 启动失败。

## 3. 输出面

### 3.1 stdout / stderr / file

- 三者都是 `tracing_subscriber::fmt` layer，`format: text`（默认）或 `json`；text 可用 `ansi: true` 加颜色（默认关，日志文件可 grep）。
- 三者都经 `tracing-appender` 的**非阻塞**写线程：fmt 默认同步写 stdout，部署把 stdout 接了不排水的管道时，同步写会永久 park worker 线程；非阻塞写线程拥有管道，emitter 永不阻塞。
- 文件路用自研 `RollingWriter`（仍包在 `tracing-appender` 非阻塞写线程里）：`rotation` + `filename_prefix/suffix` + `max_files`；文件名为 `<prefix>.<日期时间>.<suffix>`（`never` 时无日期段）。`max_size_mb` 开启后同一时间键内按大小切分为 `.001`/`.002`…，重启会接着最后一个分片追加。
- 缓冲默认 12.8 万行，**满则丢弃且静默**（`tracing-appender` 的计数器未暴露）；`WorkerGuard` 随 `Logging` 生命周期，正常退出时尽力冲刷（每路发送关闭 100ms + 等待 ≤1s）。
- 行形状与旧版一致：时间戳（UTC）→ 级别 → span 字段（`request{…}`）→ target → 消息/字段。JSON 模式每条事件一个 JSON 对象。

### 3.2 database：`sys_runtime_logs`

- 表由 **database 插件在 `Logging::start` 时自动创建**（`auto_create: true` 默认；`CREATE TABLE IF NOT EXISTS` + `created_at`/`request_id` 索引），不走迁移链、没有 ledger；未启用 database 输出则不建表。`auto_create: false` 时要求表已存在，否则只禁用这一路。列：`id BIGSERIAL`、`created_at TIMESTAMPTZ`、`level`、`target`、`message`、`fields JSONB`、`request_id`、`module_path`、`file`、`line`、`thread`；索引 `created_at`、`request_id`。
- 写入使用**独立 sea-orm 连接**（池 1–2、`sqlx_logging(false)`），批量 INSERT；`fields` 合并了事件字段与父 span 字段（`http.request_id`/`http.status`/`http.latency_ms` 等），`request_id` 列从 `http.request_id`（或 `request_id`）提取，便于按请求检索。
- **递归安全**：DB writer 的连接关闭语句日志；DB 这一路的过滤又硬性排除 `sqlx` target。因此日志 INSERT 不会产生新的日志事件。
- **失败策略**：连接失败、`auto_create: false` 且表不存在 → 只禁用 database 这一路，stderr 打一行 `[rushwind.logging] sink disabled: …`，其他输出继续；批量 INSERT 失败 → 重试一次后丢弃该批，stderr 限频（60s）提示。
- 队列容量 `queue_capacity`；满则 `try_send` 失败丢弃（首次丢弃 stderr 一行）。
- **保留期**：`retention_days` 可选。开启后 `start` 立即清理一次，之后每 `retention_interval`（默认 1h）按 `created_at` 每批 1 万行 `DELETE` 更早的行；清理失败只告警（限频），不影响写入。`auto_create: false` 时若表上没有 `created_at` 索引，清理会慢，建议自行补索引。
- 建议 `level: warn`：access 行（`rushwind.http`）是每请求一行，入 info 会把库撑得很快；要查访问日志用文件/采集器。
- 典型查询：

  ```sql
  SELECT created_at, level, target, message, request_id, fields
  FROM sys_runtime_logs
  WHERE created_at > now() - interval '1 hour'
  ORDER BY id DESC LIMIT 50;

  SELECT count(*), level FROM sys_runtime_logs
  WHERE created_at > now() - interval '1 day' GROUP BY level;
  ```

- 保留：本轮不做自动清理；生产按需加 `created_at` 索引上的定期 DELETE（或用分区表）。`fields` 里可能带业务标识，按敏感数据管理。

### 3.3 fluent：Fluentd forward

- 每行编码为 MessagePack 数组 `[tag, unix_seconds, record_map]`，经 TCP 发送；`record_map` 是结构化记录（timestamp/level/target/message/fields/module_path/file/line/thread）。
- 断线重连（`reconnect_interval`）；连接/写入失败 → 该条丢弃 + stderr 限频提示；emitter 不等待。
- endpoint 只支持 `tcp://host:port`；TLS 不在本轮范围。

### 3.4 http：云厂商/采集器桥接

- 批量 `POST` JSON **数组**（`Content-Type: application/json`），可配 `headers`（Authorization 等）、`batch_size`、`flush_interval`、`timeout`。
- 非 2xx/网络错误 → 重试一次（200ms 后）→ 仍失败则丢弃该批 + stderr 限频提示。
- 云厂商（阿里云 SLS、腾讯云 CLS 等）不内置签名 SDK：把本 sink 指向官方 collector / Vector / Fluent Bit 的 HTTP 入口，由采集器做厂商协议与鉴权。这是本轮明确的范围边界（原生签名+protobuf 客户端不做）。

### 3.5 其余内置 sink

| kind | 行为 |
|---|---|
| `syslog` | RFC 5424，`udp://`、`tcp://` 或 `tls://`（系统根证书或 `ca_file`）；PRI/severity 按 facility+level，MSG 是结构化 JSON |
| `loki` | Loki push API，按配置 `labels` + `level` 分组成 streams；line 是 JSON record |
| `otlp` | OTLP/HTTP JSON `resourceLogs`；`service_name`/`resource_attributes`、severity 映射、字段转 AnyValue |
| `journald` | Unix 原生 journal 字段（PRIORITY/SYSLOG_IDENTIFIER/MESSAGE/RUSHWIND_*）；非 Unix 构建明确报错 |
| `redis` | Redis Streams `XADD`，可选 `MAXLEN ~`，批量 pipeline；连接失败只禁用这一路 |
| `discard` | 丢弃所有事件（测试/压测/临时关一路） |
| `memory` | 最近 N 条 ring buffer；`rushwind_bootstrap::logging::recent(n)` 读取 |
| `archive` | JSONL 归档（gzip/zstd/plain、按天/时滚动、`max_files`、`max_size_mb` 按大小切分）；可选 `upload` 把每个完成文件上传 S3/MinIO（SigV4 PutObject）；block_in_place，需 multi-thread runtime |
| `nats` | NATS core 协议 `PUB`，JSON payload；无 TLS |
| `kafka` | 经框架 `rushwind-broker-kafka` 引擎：`endpoint` 是逗号分隔 bootstrap 列表，每条记录一个 JSON 消息；`request_id` 作 Kafka 分区键（同请求同分区有序）；失败重试一次（重试前重连）仍失败丢弃 + 限频 stderr |
| `amqp` | 经框架 `rushwind-broker-rabbitmq` 引擎：JSON 记录发 `amq.topic`，`topic` 是 routing key；断线由引擎后台重拨，重试一次后丢弃 + 限频 stderr |
| `pulsar` | 经框架 `rushwind-broker-pulsar` 引擎：`request_id` 作分区键；失败重试一次（重试前重连）仍失败丢弃 + 限频 stderr |
| `eventlog` | Windows Event Log（Application 日志，仅 Windows）：classic `ReportEvent`，每条记录一行 `target: message {fields}`（超 31.8K 截断）；`register: true` 时 start 尝试注册源（需管理员，失败仅告警）；未注册源的事件在日志里但查看器无法渲染消息文本（系统限制）；非 Windows 构建明确报错 |
| `sampling` | 包装 `inner` sink：`every: N` 或 `probability: 0.0..=1.0`（互斥）；`rules` 按 target 前缀覆盖策略（最长前缀优先），未命中用顶层策略；`targets` 前缀列表只治理匹配 target，其余透传 |
| `rate_limit` | 包装 `inner` sink：token bucket，`max_per_second` + `burst`；`rules` 按 target 前缀给专属桶（最长前缀优先）；`targets` 前缀列表只治理匹配 target |

这些插件同样是“一 sink 一 crate + bootstrap `logging-*` feature”；应用只需要在 `logger.yaml` 写 `kind` 并开对应 feature（`logging-all` 已包含全部）。

`archive` 的 `upload` 段（可选）在每个文件轮转完成时发一个 SigV4 签名的 `PutObject`：

```yaml
- kind: archive
  dir: ./logs/archive
  rotation: daily
  max_size_mb: 100
  upload:
    endpoint: "http://127.0.0.1:9000"   # MinIO；AWS 用区域端点
    bucket: rushwind-logs
    region: us-east-1                   # 缺省读 AWS_REGION / AWS_DEFAULT_REGION
    prefix: admin                       # 对象键 = {prefix}/{归档文件名}
    access_key: minioadmin              # 缺省读 AWS_ACCESS_KEY_ID
    secret_key: minioadmin              # 缺省读 AWS_SECRET_ACCESS_KEY
    session_token: ""                   # 可选，缺省读 AWS_SESSION_TOKEN
    path_style: true                    # true 走 /bucket/key（MinIO）；false 走 bucket.host（AWS）
    backfill: true                      # 启动时补传无标记的本地文件
    retry_interval: 5m                  # 周期重扫未上传文件
    delete_after_upload: false          # true 则上传后删本地（对象键加 run 后缀）
    server_side_encryption: AES256      # 可选：AES256 | aws:kms
    sse_kms_key_id: ""                  # 可选：aws:kms key id
    timeout: 10s
```

- 成功上传后写 `<dir>/.uploaded/<文件名>` 标记；启动扫描与周期重扫只补传没有标记的文件，`max_files` 清理旧文件时一并删标记；正在追加的活动文件不会被重扫。
- 上传失败重试一次，仍失败保留本地文件 + stderr 限频告警，等待下一轮重扫；停止时最后一个文件只给 2s 上传预算，超时保留本地、下次启动补传。
- `delete_after_upload: true` 时成功上传后删本地文件，对象键追加进程级 `.run_id` 后缀避免重启覆盖旧对象。
- 本地文件不因上传删除（除非显式开启 delete），保留期仍由 `max_files` 管；不自动建桶；单文件超过 5 GiB 明确报错并保留本地（不做 multipart，用 `max_size_mb` 控制）。
- 不跟随重定向：endpoint 与 `region` 不匹配时 AWS 的 301 会作为错误暴露，而不是把 PUT 重放。

队列型 sink 的 `enqueued`/`queued`/`dropped` 与 stdout/file 的 `dropped` 可从 `rushwind_bootstrap::logging::sink_stats()` 读取（`label` 区分多路）。admin 已接线：装配出 metrics 引擎时，应用每 15s 把快照打成 `rushwind_logging_sink_{queued,enqueued,dropped}{sink,output}` gauge，`/metrics` 可抓。

### 3.6 背压与失败语义（所有 sink 一致）

| 环节 | 行为 |
|---|---|
| 发射端 | `RecordLayer::on_event` 只做字段采集 + `try_send`；**绝不 await / 阻塞** |
| 队列满 | 丢弃新记录；每路首次丢弃向 stderr 打一行 |
| 网络/DB 失败 | 重试/重连后丢弃；stderr 限频（60s）诊断；不回到 tracing（防递归） |
| 关停 | `Logging::shutdown` 先停网络 writer（每路 ≤2s，尽力排空队列），再 drop 非阻塞 guard 冲刷 stdout/stderr/file |
| 进程被杀 | `SIGKILL`/abort 会丢缓冲与在途队列；`SIGTERM` 走正常关停路径 |

## 4. 事件面清单

### 4.1 框架：三个 target

| target | 级别 | 事件与字段 | 何时 |
|---|---|---|---|
| `rushwind.http` | INFO | 每条请求一个 span：`http.method`、`http.path`、`http.request_id`、`http.status`、`http.latency_ms`；响应返回后发事件 `request handled` | 每个 REST 请求（含 4xx/5xx、CORS 预检）；**SSE 不是这条通道** |
| `rushwind.panic` | ERROR | `panic captured`：`message`、`sequence`（进程内单调）、`location`、`thread`、`context`（`k=v` 空格串，无上下文为 `-`） | 任何线程的 panic（HTTP handler、worker、cron、SSE） |
| `rushwind.bootstrap` | ERROR | `application lifecycle ended non-cooperatively`：`error` | 生命周期**非协作**结束（panic/超时/绑定失败）；信号优雅关停返回 `Ok`，**不打印任何行** |

访问行的三个易错点：

- **`http.status`/`latency_ms` 是响应返回后补记的**；span 字段在事件行首展开。若过滤把 INFO 关掉，span 与事件一起消失，不是只少状态。
- **panic 的请求没有访问行**：层序是 `request-id → recovery → logging → cors → timeout → 路由`，handler panic 会从 `logging` 的未来里 unwind 出去（事件没机会发），由外层 `recovery` 接住回 `500 INTERNAL_PANIC`（线上不带 handler 细节）。所以"客户端收到 500、访问日志里找不到这条"首先怀疑 panic，去 `rushwind.panic` 找同一 `request_id`。
- **`http.request_id` 来自框架 request-id 层**（入站只认 `x-request-id`，否则现生成 32 位 hex），并写回响应头 `X-Request-ID`；浏览器侧默认能读（CORS 默认 expose 该头）。它和审计表的 `request_id` **不是同一个来源**，见 §6。

Panic 行的落地顺序与语义：

1. 进程级 dispatcher 钩子先调用**捕获的前一个钩子**（std 默认钩子）→ **stderr** 照常出现 `thread '…' panicked at …`（`RUST_BACKTRACE` 仍作用于 stderr 这一份）；
2. 再把 `PanicReport` 入队给独立 worker，投递给 `TracingReporter` → tracing 事件 `rushwind.panic`（进各输出）；
3. 钩子**阻塞等待投递完成**再放行 unwind（crash-flush），所以致命 panic 的那一行在进程退出前已经写出；
4. reporter 自身 panic 不会带走进程（worker 在 panic 机制之外，逐个 `catch_unwind`）；一个慢 reporter 会拖住其后的所有报告（罕见路径）。

HTTP panic 的 `context` 带 `method`/`path`/`request_id`（recovery 层按请求注入）；worker/SSE/cron 的 panic 通常没有请求上下文，只有 `message`/`location`/`thread`。

边界：panic reporter 在 `Bootstrap::build()` 装配末尾才插上（`server.yaml` 的 `panic_reporting`，缺省开）。**装配完成之前**（配置加载、DB/Redis 连接、迁移、种子）的 panic 只有 std 默认的 stderr 输出，没有 `rushwind.panic` 行。

`server.yaml` 里会改变上述行为面的开关（均缺省开）：

| 开关 | 关掉后 |
|---|---|
| `servers[].edge.logging: false` | 无访问行；应用事件与 SQL 面不受影响 |
| `servers[].edge.request_id: false` | 无 id 层：访问行 `http.request_id=""`、响应头无 `X-Request-ID`、panic context 无 `request_id` |
| `servers[].edge.recovery: false` | handler panic 直接断连接：`rushwind.panic` 行仍在，客户端拿不到 `500 INTERNAL_PANIC` 信封 |
| `servers[].edge.timeout` | 不是日志开关；超时回 `504 DEADLINE_EXCEEDED`，访问行照记 `http.status=504` |
| `panic_reporting.enabled: false` | 不插默认 `TracingReporter`：panic 只剩 stderr 的 std 默认行 |

### 4.2 应用：`rushwind.admin.*` 与模块路径

应用自身的事件多数带显式 target；下表按"排障时先看哪个 target"组织（消息是逐字锚点，可直接 grep）：

| target | 级别 | 消息锚点 / 字段 | 含义与处置 |
|---|---|---|---|
| `rushwind.admin.migrate` | INFO / ERROR | `applied <name>`；`pg_extension vector present = <bool>`；`migrate failed right after <last>` | 迁移逐步应用；失败行点名"上一条成功的迁移"，用它定位下一条 DDL（PG 只给事务内行号） |
| `rushwind.admin.config` | WARN | `optional config file unreadable`（`error`、`path`） | 可选配置文件读不了（如 `jwt_public_key.pem`），已走兜底 |
| `rushwind.admin.authz` | INFO | `policy snapshot reloaded`（`engine`、`rules`、`subjects`） | 非 noop 引擎的策略快照装载；`rules/subjects` 为 0 时先查角色→权限点绑定 |
| `rushwind.admin.error` | WARN（≥500）/ DEBUG（4xx） | `error envelope raised`（`status`、`reason`、`message`）；`error envelope raised (no reason)`；`reset policies error` | 所有错误信封的汇聚点：5xx 是服务端故障（该告警），4xx 是预期客户端错误（默认 `info` 下不可见，需要时开 debug） |
| `rushwind.admin.audit` | WARN | `login audit insert failed (best-effort skipped)`（登录/API/操作/权限四族各一条） | 审计写库失败**不影响请求**；请求成功但审计缺行时看这里 |
| `rushwind.admin.redis` | WARN | `session whitelist read failed (fail-closed)`、`blacklist check failed (fail-open)`、`lockout counter read failed (fail-open)`、`captcha counter read failed (fail-open)` | Redis 故障时的策略分叉：会话白名单失败=拒（fail-closed），黑名单/限流计数失败=放（fail-open） |
| `rushwind.admin.scheduler` | INFO / WARN | `tenant_expiry_scan finished`（`count`）、`audit_log_archive: retention export skipped (no archive dir)`、`stub executor fired`（`type_name`、`payload`）、`unknown task type`、`job decode failed`、`queue poll error`、`invalid cron spec` | 任务 worker/cron 面。`stub executor fired` 是占位执行器（`backup`/`broadcast_message`/`script_task`）每触发一次一行；`queue poll error` 在 DB 故障时会持续刷 |
| `rushwind.admin.mfa` | INFO | `admin reset mfa for user`（`admin_uid`、`target_uid`） | 管理员重置他人 MFA 的运行日志留痕 |
| `rushwind.admin.sso` | WARN | `sso login rejected: email not verified at IdP` | OIDC 登录拒绝（`email_verified` 非真） |
| `rushwind.admin.notify` | WARN | `mark result for delivery failed`（`error`） | 通知投递结果回写失败（best-effort） |
| `rushwind.admin.print` | WARN | `print-generate rejected`、`print-generate record usage failed` | 打印生成护栏拒绝 / 用量回写失败 |
| `rushwind.admin.ai_revision` | WARN | `snapshot before update agent app failed`、`snapshot before restore agent app failed`（`app_id`、`error`） | AI 应用修订快照失败（best-effort） |
| `rushwind.admin.bi_revision` | WARN | `snapshot before update dashboard failed`、`snapshot before restore dashboard failed`（`dashboard_id`、`error`） | BI 看板修订快照失败（best-effort） |
| `rushwind.admin.agent_graph` | DEBUG | `node probe result`（`probe_data`） | 调试探针，默认不出现 |

未显式写 target 的事件落在**模块路径**（crate 名起头）：`main.rs` 的启动告警 target 是 `admin`（开发私钥未配置那行），若干服务的 best-effort 告警是 `admin::admin::services::…`。过滤它们用模块路径前缀（`admin=warn`），不要假设都在 `rushwind.admin.*` 下。

### 4.3 SQL 面：`sqlx::query`

应用把 sea-orm `ConnectOptions` 的 `sqlx_logging(true)` 打开，且**沿用 sea-orm 的默认语句级别 `Info`**（`ConnectOptions::sqlx_logging_level` 默认 `Info`，驱动把它传给 sqlx 的 `log_statements`）——所以：

- 默认 `RUST_LOG=info` 下，**每条 SQL 一行**，target `sqlx::query`，字段 `summary`（前 4 个词）、`db.statement`（完整 SQL，换行以 `\n` 转义、保持单行）、`rows_affected`、`rows_returned`、`elapsed`/`elapsed_secs`；
- **慢语句**（≥1s，sqlx 默认阈值）升级到 **WARN**，消息 `slow statement: execution time exceeded alert threshold`；
- `db.statement` 是带引号的字符串字段（默认字段格式器按 `Debug` 转义），按行切分不会把一条语句拆开；
- **绑定参数不进语句行**（sqlx 默认 logger 不打印 args）；但 SQL 文本里的字面量、表名、列名都在，且 5xx 的 `error envelope raised` 会带服务端错误文本——日志访问权限按敏感数据对待。

> 生产基线：`RUST_LOG=info,sqlx=warn`（保留访问行、应用 info/warn 与慢语句告警，去掉逐语句洪水）。或更省：`RUST_LOG=warn,rushwind.http=info`（只留访问行 + 所有 warn/error，慢语句仍是 WARN）。要逐语句排查时临时 `RUST_LOG=info,sqlx=debug`（`debug` 还会带出 sqlx 内部事件）。
>
> database 这一路**永远不写 `sqlx` 事件**（硬性排除），即使 `RUST_LOG` 打开了 debug。

## 5. 过滤

### 5.1 `RUST_LOG` 语义

- 标准 `tracing` 语法，**不是** `RUSHWIND_` 前缀；启动时读一次，**运行期不重载**（改了要重启）。
- 未设置 → `info`。
- **设置为空串** → `try_from_default_env()` 返回一个**空过滤器**：没有任何指令匹配，**所有事件关闭**（比 `=error` 更狠）——容器编排里留一个 `RUST_LOG=` 空值即可让部署"全盲"。
- **格式非法**（如 `info,foo=bar`）→ `try_from_default_env()` 返回 `Err`，`rushwind_logging::init` 的兜底把整串换成 `info`；不是"部分生效"。
- target 匹配是**朴素前缀**（`starts_with`），不是模块段边界：`sqlx=off` 同时命中 `sqlx::query`；`rushwind=off` 会把 `rushwind.http`/`rushwind.panic`/`rushwind.bootstrap`/`rushwind.admin.*` 一起关掉——关 `rushwind.panic` 等于把 panic 汇报也关了。

### 5.2 每路 level

`logger.yaml` 每路 `level` 只做**进一步收紧**；所有路共享 `RUST_LOG` 的 callsite 兴趣。例：`RUST_LOG=info` + file `level: warn` → 文件只有 warn/error；`RUST_LOG=warn` + stdout `level: info` → stdout 也只有 warn/error（INFO 在总闸被拦）。

### 5.3 配方

| 目的 | 配置 |
|---|---|
| 本地默认（stdout，访问行 + 每条 SQL） | `RUST_LOG=info` |
| **生产推荐** | `RUST_LOG=info,sqlx=warn` |
| 极简（访问行 + 告警，含慢 SQL） | `RUST_LOG=warn,rushwind.http=info` |
| 任务面 info + 全局告警 | `RUST_LOG=warn,rushwind.admin.scheduler=info` |
| 逐语句 SQL + sqlx 内部细节 | `RUST_LOG=info,sqlx=debug` |
| 关掉框架访问行，只留应用与告警 | `RUST_LOG=info,rushwind.http=off` |
| 静音某模块 | `RUST_LOG=info,admin::admin::services::ai_agent=off` |

注意：

- **不要**用 `rushwind=off` 图省事——`rushwind.panic`/`rushwind.bootstrap` 也被一起关掉；
- 非法指令整串回退 `info`，改完先确认"过滤是否真的生效"（例如 `sqlx=off` 后 SQL 行应消失）；
- 改 `RUST_LOG` 或 logger.yaml 必须重启进程（没有热重载）。

## 6. 关联 ID：同一请求的三个名字（重要 seam）

| 名字 | 值从哪来 | 落在哪 |
|---|---|---|
| **edge request id** | 入站 `x-request-id`，否则现生成 32 hex | 访问行 `http.request_id`；响应头 `X-Request-ID`；database 行的 `request_id` 列（从合并字段提取） |
| **audit request_id** | `x-request-id` → `x-correlation-id` → `x-fc-request-id` → uuid v4 | 登录/API/操作/权限审计表的 `request_id` 列（`apps/admin/src/admin/audit.rs:149`） |
| **policy trace_id** | `traceparent` 的 32 位 trace-id → `x-request-id` → 空 | 策略评估表 `sys_policy_evaluation_logs.trace_id`（空则 NULL） |
| — | 审计中间件**不写**各表的 `trace_id` 列（预留位） | 四族审计行的 `trace_id` 为 NULL |

三者的对齐关系取决于入口传了什么：

| 入口请求携带 | 访问行 id | 审计表 request_id | 策略评估 trace_id |
|---|---|---|---|
| `x-request-id: R` | `R` | `R` | `R` |
| 只有 `x-correlation-id: C` | 现生成 `A` | `C` | 空 |
| 只有 `traceparent: …-T-…` | 现生成 `A` | uuid `U` | `T` |
| 什么都不带 | 现生成 `A` | uuid `U` | 空 |

**运维结论**：要让"访问日志 ↔ 审计行 ↔ 策略评估行"三处可串，**入口/网关必须注入 `x-request-id`**（保留客户端传入的同名头亦可）。只注入 `traceparent` 只能对齐策略评估，访问行与审计行各自生成、互不相识。审计写入是 best-effort（失败只落 `rushwind.admin.audit` warn），**运行日志不是审计的替代品**；审计缺行时先查那条 warn。

## 7. 生产：收、转、留、警

### 7.1 落地与轮转

- **stdout/stderr**：由容器 runtime（Docker `json-file`/`fluent-bit`/`awslogs`）、systemd journald、K8s 容器日志接走；stdout 必须持续排空（否则触发非阻塞缓冲的静默丢弃）。
- **file**：`dir`/`rotation`/`max_files` 自带轮转；采集器读目录即可。应用不额外做保留策略。
- **database**：表在业务库里，按 DB 备份/保留策略管理；建议开启 `retention_days`（插件周期分批清理），并控制这一路 `level: warn`。
- **fluent/http**：由 Fluentd/collector/云厂商入口接收；本应用只负责发送，重试一次后丢弃。

### 7.2 告警锚点

| 锚点 | 含义 |
|---|---|
| `rushwind.panic`（任何一行） | 进程内 panic；HTTP 场景伴随 500 INTERNAL_PANIC 且无访问行 |
| `rushwind.bootstrap`（`application lifecycle ended non-cooperatively`） | 进程即将退出：绑定失败/teardown 超时/panicked server |
| `rushwind.admin.migrate` 的 `migrate failed right after` | 启动迁移失败，进程随后退出 |
| `rushwind.admin.error` 且 `status>=500` | 服务端错误信封（含 `error envelope raised (no reason)`） |
| `rushwind.admin.redis` 的 `fail-closed` | Redis 故障导致会话校验拒绝——用户侧表现为掉登录 |
| `rushwind.admin.audit` 的 `insert failed` | 审计缺行风险（合规面） |
| `sqlx::query` 的 `slow statement`（WARN） | 慢查询（默认 ≥1s） |
| `[rushwind.logging] … sink …`（stderr） | 某一路日志输出自身故障（限频 60s） |

### 7.3 其他运行期事实

- **没有"listening on :7788"这类启动宣告行**。进程是否可用用探针判断（`curl /admin/v1/captcha`），不要用"日志出现了某行"判断；反向也一样——日志安静不等于进程死了。
- **正常关停不打印任何行**（`run_logged` 只在非协作结束时发 `rushwind.bootstrap`）；别把"没有退出日志"当异常。
- **丢弃是静默的**：非阻塞缓冲/有界队列满时直接丢（网络/DB sink 首次丢弃有 stderr 一行）。排查"日志缺了一段"时先看 stdout 消费端与各 sink 的队列压力。
- **stderr 与 stdout 是两份**：panic 时 stderr 有 std 默认的 `thread panicked`（含 backtrace 开关），stdout 有结构化 `rushwind.panic`（若 stdout 路启用）。只收一份会缺信息或重复；建议两份都进同一采集管道并带流标记。
- **UTC**：时间戳是 UTC；本地排障先换算，或让采集器统一转。

## 8. 当前不提供什么（边界与演进）

| 能力 | 现状 | 备注 |
|---|---|---|
| stdout / stderr / file | 有（text/JSON、非阻塞、文件滚动） | `logger.yaml` 配置 |
| database | 有（`sys_runtime_logs`，批量、异步、fail-open） | 插件 start 时自动建表；建议 warn 级 |
| fluent | 有（TCP MessagePack forward） | 无 TLS |
| http webhook | 有（批量 JSON POST） | 云厂商走 collector 桥接 |
| syslog | 有（RFC 5424 UDP/TCP/TLS） | TLS 用系统根或 `ca_file` |
| loki | 有（Loki push，label 分组） | Grafana 原生 |
| otlp | 有（OTLP/HTTP JSON logs） | 与 tracer 标准对齐 |
| journald | 有（Unix 原生字段） | 非 Unix 构建报错 |
| redis | 有（Redis Streams XADD） | 可选 MAXLEN |
| discard | 有（丢弃） | 测试/压测/临时关一路 |
| 日志采样 | 有 | `logger.yaml` 的 `sampling`/`rate_limit` 装饰器（支持按 target 前缀 `rules`） |
| OTLP / 分布式追踪导出 | 无 | `rushwind-bootstrap` 的 `trace` feature 未启用，`server.yaml` 无 `tracer` 节；运行日志不解析 `traceparent`（只有策略评估行用它当 trace id） |
| Prometheus `/metrics` | 有 | `server.yaml` 的 `metrics` engine + http `mounts.metrics`；sink 统计 gauge 每 15s 刷新 |
| `/healthz`、`/readyz` | 有 | `server.yaml` 的 `health` 节 + http `mounts.health`；当前无注册 checker（readiness 恒过），依赖 checker 待接 |
| 原生阿里云 SLS / 腾讯云 CLS / AWS / Azure / GCP 客户端 | 无（明确不做） | 用 http/otlp/loki sink + 官方 collector/Vector/Fluent Bit |
| 自动保留/清理 | 有 | database 插件 `retention_days` 周期分批清理 |
| 日志内建脱敏 | 有（字段级） | `logger.yaml` 每路 `redact_fields`（text/JSON/record sinks 覆盖）；不打印请求体/绑定参数仍是默认行为 |

要补分布式追踪：打开 `rushwind-bootstrap` 的 `trace` feature，并在 `server.yaml` 增加 `tracer` 节（feature 未编入时装配会**响亮失败**，不会静默降级）。另外：`logger.yaml` 的每路 `level`/`exclude_targets` 改文件即热生效（`reload_interval` 默认 5s 轮询），sink 拓扑改动仍需重启。

## 9. 变更指南

### 9.1 加一条运行日志

```rust
// target 约定：rushwind.<module>.<area>；消息用英文（与现有日志一致）；
// 标识符放结构化字段，不要拼进 message。
tracing::warn!(
    target: "rushwind.admin.template",
    template_id,
    error = %e,
    "template seed skipped"
);
```

| 选择 | 规则 |
|---|---|
| target | 框架面保持 `rushwind.*`；应用面 `rushwind.admin.<area>`；fork 模块用 `rushwind.<module>.<area>` |
| 级别 | ERROR=进程/子系统不可继续；WARN=服务端故障或 best-effort 失败（运维该看）；INFO=状态变化（启动、任务完成、策略装载）；DEBUG=排障细节（默认不可见） |
| 内容 | 消息是可 grep 的稳定锚点；变量用字段（`error = %e`、`id`），不拼字符串；不放口令/token/请求体/个人数据 |
| 频率 | 每请求路径上只放 DEBUG；WARN/INFO 不得在热路径按请求刷屏（例外：访问行由框架统一发） |

### 9.2 测试日志行为

- 单元/集成测试默认**没有订阅者**，`tracing` 调用是 no-op——测试里不要靠日志断言；要断言"事件发生了"就自己装一个测试 layer/`with_test_writer`，或把可观察结果做成返回值。
- 多路组装的端到端范式见框架 `crates/rushwind-bootstrap/tests/logging.rs`（`--features logging-all`）：`init_from_optional_yaml` → 发事件 → `shutdown` → 读文件。
- 字段/过滤的 layer 级测试见框架 `crates/rushwind-logging/src/layer.rs` 的 `tests`（span 字段合并、level/target 过滤）。
- panic 汇报的测试范式见 `apps/admin/tests/panic_500_simulation.rs`：`rushwind_panic::plug` 一个自定义 `PanicReporter` 收 `PanicReport`，断言 `context` 里的 `method`/`path`/`request_id`（与默认 `TracingReporter` 并存，不互斥）。
- 契约/回归台架不依赖日志文本；教程层的日志示例只作排障锚点，不构成线上契约。

### 9.3 新增 sink 插件

日志 sink 的扩展点在**框架仓**，不在应用里：

1. 新建 `crates/rushwind-logging-<name>`，依赖 `rushwind-logging` 与协议栈；
2. 实现 `rushwind_logging::LogPlugin`：`kind()` + `build(&OutputConfig) -> PluginOutput { layer, handle }`；需要异步资源时实现 `PluginHandle::start/shutdown`；
3. 暴露 `pub fn register(registry) -> registry`；
4. 在 `rushwind-bootstrap` 加 `logging-<name>` feature + 可选依赖 + `default_registry()` 一行（或应用用 `rushwind_logging::init_with(config, registry)` 显式组合）；
5. 应用侧只需要 `logger.yaml` 写 `kind: <name>` 并开对应 bootstrap feature。契约与完整示例见框架仓 `docs/logging.md`。
