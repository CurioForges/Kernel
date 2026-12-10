# Built with Atelier Kernel / 应用案例

These projects use the same kernel for different workloads. The project links below describe what each team makes public; listing an application does not change its license.

这些项目在不同业务场景中使用同一个内核。项目开放范围以各自页面为准，登记案例不会改变项目的授权。

| Project / 项目 | What it does / 用途 | Availability / 开放范围 | Maintainer / 维护者 |
| --- | --- | --- | --- |
| [RunnerMeld](https://github.com/CurioForges/RunnerMeld) | Pools free CI compute for Gitea Actions across providers. 聚合多家厂商的免费 CI 算力。 | Open source / 开源 | CurioForges · Official / 官方 |
| [Atelier](https://github.com/CurioForges/App) | Windows workbench for automated media production and publishing, including video localization. 面向视频本地化、创作与发布的 Windows 媒体工作台。 | Public desktop repository; the application is distributed under proprietary terms. 桌面仓库公开，应用按专有条款分发。 | CurioForges · Official / 官方 |

- **RunnerMeld:** The Cluster, Web and provider domains use kernel hosting and supervision, named-message routing and durable state. Gitea assigns jobs to native runners.<br>
  Cluster、Web 和厂商域复用进程托管与监督、具名消息路由和持久化；实际任务由 Gitea 分配。
- **Atelier:** The kernel hosts long-running production domains and connects pipeline, scheduling and publishing stages across languages, with persisted state and structured logs.<br>
  内核托管长时间运行的生产域，连接管线、调度和发布等跨语言环节，并提供持久状态和结构化日志。

## Add your project / 登记你的项目

Open-source and closed-source projects in any domain are welcome. Participation is voluntary. Submit a [pull request](https://github.com/CurioForges/Kernel/pulls) editing this file. Include the project name, a one-sentence description, a public URL, the kernel capabilities it actually uses, and its maintainer and availability. A public product page is enough for a closed-source project. Only submit information you are authorized to publish; do not include private source, credentials or internal URLs.

欢迎实际使用 Atelier Kernel 的项目自愿登记，不限业务领域，开源与闭源均可。通过 [PR](https://github.com/CurioForges/Kernel/pulls) 修改本页，提供项目名称、简介、公开地址、实际使用的内核能力、维护者和开放状态。闭源项目可只给公开产品页。仅提交有权公开的信息，不要附私有源码、凭证或内部地址。
