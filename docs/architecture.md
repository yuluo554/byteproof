# 架构

```
cli.py            只做参数解析 + 分派 + 呈现（≤400 行，无业务计算）
  ├─ auditors/registry.py   唯一显式注册表：15 个活跃器官集中声明
  │    └─ auditors/<slug>/  每器官一个子包：input → evaluate → verdict
  │         └─ core/        Basis / Record / Report / Pack（不 import 器官）
  ├─ io/             宿主输入层：subject / basis / 展示标签（无判定、无器官 import）
  └─ pack/           R2 真实工件验收：reader / contract / accept / verify / store
       └─ io/         规则包复用，避免第二份解析
```

## 依赖方向

`cli → (auditors | pack | io) → core → data`。`core` 不 import 器官；器官之间互不 import；
器官不读文件，规则包由宿主 `io` 层注入。唯一注册表在 `auditors/registry.py`，
没有 `importlib` 扫描、没有 entry point 动态发现；新增或退役器官必须改这张表。

## 数据流

`check`：输入 JSON/stdin → `io.load_subject` → 必填字段检查 → `io.load_basis`
→ `Pack.evaluate` → `core.Report` → stdout 文本或 JSON 账本。

`pack/receipt`：真实 wheel/zip 字节 → `reader` 只读装载（读前后 sha 必须相等）
→ `contract` 校验 → `accept` 按 profile 重跑器官 → `receipt` → `verify` 第二侧重读重跑
与七轴对照 → `.staging/` 校验通过后原子发布。

## 目录边界

`data/` 与 `fixtures/` 是能力资产（规则包、阈值快照、账本样例），逐文件 sha256 冻结，
不随代码重写变化。`docs/schemas/` 是四类 R2 对象的形状真值。
`src/errcode_atlas/` 是旧产品真实能力的模块入口，保留；旧 console script 已退役。
