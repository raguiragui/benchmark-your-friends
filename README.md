# Benchmark Your Friends

![Benchmark Your Friends logo](screenshots/logo_template.png)

# How to use

Download from releases, and run the exe. Don't trust it? The source is here and you can build it yourself. 

**Hide and show people's avatars while the tool is running** That's it. Try to give 5 seconds between hide/show events and keep your menu up and don't run around too much. This tool takes the performance difference that avatar did to your framerate. 

Why all milliseconds? Your computer has 11.1ms to produce a frame to reach 90fps. If an avatar takes 1ms to render (CPU and GPU mostly run at the same time) then you can run 11 of them (and the world) before you dip below 90fps. 

_Passive mode_ - Data is also collected from people joining and leaving instances, but this is slow and noisy so while you don't actually have to do anything if you run this for months, it's not going to be good data.

**Installation is done in Settings -> Install.** this makes it start and stop with steamvr. 

There's also some graphing tools and stuff but it's fairly self explanatory. 

## How good is this data these are large numbers

I do not actually know. Take the exact numbers with a grain of salt and treat them more like a way to find the heaviest avatars more than getting an objective number out of them. 

## Linux support

Submit a pull request I didn't have time sorry, there's code at least so basically it's all UI stuff if you want a linux port.

## Data notes

Delta Frame is pretty low accuracy data, delta GPU and Delta CPU tend to be better numbers.

# AI Technical Garbage:

## Quick start

Download `benchmark-your-friends-windows.zip` from the
[v0.1-alpha release](https://github.com/raguiragui/benchmark-your-friends/releases/tag/v0.1-alpha),
extract it, and run `benchmark-your-friends.exe`. The GUI auto-starts
recording on launch; close the window to stop. To make it start and
stop with SteamVR, use Settings -> Install in the app.

Or build from source:

```sh
cargo build --release
# target/release/benchmark-your-friends(.exe)
```

```bat
benchmark-your-friends.exe            :: GUI
benchmark-your-friends.exe selftest   :: no headset needed
benchmark-your-friends.exe gui --tab 1 :: start on a tab (0 Record … 6 Settings)
benchmark-your-friends.exe install    :: copy to %USERPROFILE%\benchmark-your-friends, register SteamVR
benchmark-your-friends.exe uninstall
```

## GUI

## UI examples

![Record](screenshots/mainscreen.png)

![Results](screenshots/results_table.png)

![Graphs](screenshots/graph_view.png)

![Logo on graph view](screenshots/logo.png)


* **Record** — live capture, stat cards, color-coded event feed
  (show/hide, join/leave, context), OpenVR status.
* **Results** — every collected avatar, sortable columns, toggleable
  columns, **Export to CSV** (export matches the current view).
  Tiers: HIGH / MEDIUM / LOW / VERY LOW (< 2 pairs).
* **Graphs** — top-10 worst by largest Δ, worst GPU, worst CPU,
  GPU-vs-CPU split. White background, gray error bars, 3-sig-fig
  labels, two-line "User / Avatar" labels.
* **Custom Graph** — same analysis re-ranked: pick Top X, property
  (Δframe/Δgpu/Δcpu/confidence/pairs/sign agreement) and graph type.
* **Details** — per-avatar pairs, steady-state medians, CSV exports.
* **Debug / Settings** — diagnostics; autostart, in-headset overlay
  (off by default), install/uninstall, language (English / 日本語).

Analysis runs on a background thread every 5 s (incremental, pooled
across sessions with per-user watermarks; cache in
`analysis_cache.json`). Analysis is async so the UI never blocks.

## How it measures

Pairs are hide↔show transitions for one user (plus join as
hide→show and leave as show→hide samples, only when the avatar is
shown; avatar switches only on a hide↔show flip). Fixed ±5 s windows
around the boundary, 3 s settle, MAD-trimmed window means (not
medians, which quantize to refresh steps). Pairs are disqualified
if another player is moderated, someone joins/leaves, the world or
camera changes, the avatar switches, a lag spike (≥ 3× window
median) occurs, a window has < 25 frames, or any metric delta is
negative (shown faster than hidden is a pacing artefact).

Confidence 0–100 blends pair count, sign agreement, both toggle
directions, tier, and world-aware SNR (delta vs. that world's
background MAD). See `BENCHMARK_REVIEW.md` for the full assessment.

## Privacy

`session` data is stored locally under
`%USERPROFILE%\benchmark-your-friends\sessions\` and never uploaded.


---

# 日本語 (Japanese)

![Benchmark Your Friends ロゴ](screenshots/logo_template.png)

# 使い方

リリースからダウンロードして、exe を実行してください。信頼できない場合は、ソースも公開しているので、自分でビルドできます。

**実行中は、他のプレイヤーのアバターを非表示・表示してください。** それだけです。非表示/表示の間は 5 秒以上あけ、メニューを開いたままにし、あまり移動しないでください。このツールは、そのアバターがフレームレートに与えた性能差を測定します。

なぜミリ秒なのか？ あなたの PC は、90fps を出すために 1 フレームあたり 11.1ms の時間しかありません。アバター 1 つが描画に 1ms かかる場合（CPU と GPU はほぼ同時に動作します）、90fps を下回る前に 11 個（ワールドも含め）までしか実行できません。

**インストールは Settings → Install から行います。** これにより、SteamVR と一緒に起動・終了するようになります。

グラフ表示などのツールもありますが、だいたい直感的です。

言語は Settings（設定）から English / 日本語 を切り替えられます。

## Linux サポート

時間リンクなかったので、プルリクエストを送ってください。ごめんなさい。コード自体はあるので、UI の部分を移植すれば Linux 版になるはずです。

## データに関する注意

Delta Frame は精度があまり高くありません。Delta GPU と Delta CPU の方が良い数値になりやすいです。

# AI 技術ゴミ:

## クイックスタート

[v0.1-alpha リリース](https://github.com/raguiragui/benchmark-your-friends/releases/tag/v0.1-alpha) から `benchmark-your-friends-windows.zip` をダウンロードし、展開して `benchmark-your-friends.exe` を実行してください。GUI は起動時に自動で記録を開始します。ウィンドウを閉じると停止します。SteamVR と一緒に起動・終了させたい場合は、アプリ内の Settings → Install を使ってください。

ソースからビルドする場合:

```sh
cargo build --release
# target/release/benchmark-your-friends(.exe)
```

```bat
benchmark-your-friends.exe            :: GUI
benchmark-your-friends.exe selftest   :: ヘッドセット不要
benchmark-your-friends.exe gui --tab 1 :: タブを指定して起動（0 記録 … 6 設定）
benchmark-your-friends.exe install    :: %USERPROFILE%\benchmark-your-friends にコピーし、SteamVR に登録
benchmark-your-friends.exe uninstall
```

## GUI

## UI の例

![記録](screenshots/mainscreen.png)

![結果](screenshots/results_table.png)

![グラフ](screenshots/graph_view.png)

![グラフ表示のロゴ](screenshots/logo.png)

* **記録** — ライブキャプチャ、統計カード、色分けされたイベントフィード（表示/非表示、参加/退出、コンテキスト）、OpenVR の状態。
* **結果** — 収集したすべてのアバター。ソート可能な列、列の表示切替、**CSV にエクスポート**（現在の表示内容をエクスポート）。
* **グラフ** — 最も悪い上位 10 件（最大の Δ）、最悪の GPU、最悪の CPU、GPU と CPU の内訳。白背景、グレーのはずれ棒、3 有効数字のラベル、「ユーザー / アバター」の 2 行ラベル。
* **カスタムグラフ** — 同じ分析を再ランキング: 上位 X 件、プロパティ（Δframe/Δgpu/Δcpu/confidence/pairs/符号一致）、グラフの種類を選択。
* **詳細** — アバターごとのペア、定常状態の中央値、CSV エクスポート。
* **デバッグ / 設定** — 診断情報、自動起動、ヘッドセット内オーバーレイ（既定ではオフ）、インストール/アンインストール、言語（English / 日本語）。

分析はバックグラウンドスレッドで 5 秒ごとに実行されます（増分更新、セッション間でプールし、ユーザーごとのウォーターマークを使用。キャッシュは `analysis_cache.json`）。分析は非同期なので、UI はブロックしません。

## 計測方法

ペアは、1 人のユーザーの非表示↔表示の遷移です（表示されている場合のみ、参加は 非表示→表示、退出は 表示→非表示 のサンプルとして扱い、アバター切り替えは非表示↔表示の反転時のみ）。境界の固定 ±5 秒ウィンドウ、3 秒のセトル期間、MAD トリミングしたウィンドウ平均（フレームステップに量子化される中央値ではない）。他のプレイヤーがモデレーションされた場合、誰かが参加/退出した場合、ワールドやカメラが変わった場合、アバターが切り替わった場合、ラグスパイク（ウィンドウ中央値の 3 倍以上）が発生した場合、ウィンドウにフレームが 25 未満の場合、またはいずれかの指標のデルタが負の場合（表示した方が速い場合）は、ペアは除外されます。

信頼度 0–100 は、ペア数、符号一致、両方向の切り替え、ティア、そのワールドの背景 MAD に対するデルタ（ワールド対応 SNR）などを組み合わせたものです。詳細は `BENCHMARK_REVIEW.md` を参照してください。

## プライバシー

`session` データは `%USERPROFILE%\benchmark-your-friends\sessions\` にローカル保存され、アップロードされることはありません。
