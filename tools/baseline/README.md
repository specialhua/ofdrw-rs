# 渲染对比

把 ofdrw-rs 的结果与两种参考逐页比较，并记录耗时：

- `java`：Java OFDRW 2.5.3 转出的 PDF，样本为其仓库里全部 OFD（去重）
- `reader`：上游 `pdf-match` 目录里由其他阅读器生成的 PDF

被测的是两条路径：`png`（`page_png` 直接出图）和 `pdf`（`to_pdf` 后栅格化）。
指标与上游 `PDFRegressionTest` 一致：72 dpi，任一通道差值大于 16 的像素占比，目标不超过 0.5%。

```sh
tools/baseline/prepare.sh                 # 需要 curl、python3、JDK 11 以上
cd tools/baseline
cargo run --release -- ../../target/baseline
cargo run --release -- ../../target/baseline --only 发票
```

结果在 `target/baseline/report.md`，`diff/`（CI 上为 `baseline-diff` 附件）里是每份样本差异最大一页的三联图（参考、直接出图、导出 PDF），`worst.jpg` 把与 Java 差异最大的 8 份拼在一起。

`scores.tsv` 是 CI（Ubuntu arm64，字体见 `baseline.yml`）上记录的分数，变差超过 0.1 个百分点时 CI 失败。
分数与系统字体有关，**不要用其他机器的结果更新它**：改进或有意改变渲染后，从 CI 的 `baseline-report` 附件里取新的 `scores.tsv` 提交。

Java OFDRW 找不到替代字体时会跳过文字，macOS 上生成的参考因此缺字，只适合比较同一台机器上改动前后的变化。

## 出图计时

`render-bench` 逐页计时，用来比较优化前后的速度，不做像素比较：

```sh
cargo run --release --bin render-bench -- 3 ../../target/baseline/samples/*.ofd
```

第一个参数是轮数（默认 3），每份文件最多算前 10 页，144 dpi。第一轮包含字体加载等一次性开销，之后几轮接近翻页速度。
