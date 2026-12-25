# CSS gap measurement

Runs ~5,500 CSS feature checks (properties, values, selectors, at-rules, JS
globals) in both Aurora engines and prints what Chromium (WebView2) supports
and Servo does not. Test data comes from https://github.com/LeaVerou/css3test (MIT).

```bash
git clone --depth 1 https://github.com/LeaVerou/css3test /tmp/css3test
mkdir www && cp page.html www/
node gen.mjs /tmp/css3test/specs.js www/data.json
python server.py www &                       # http://127.0.0.1:8765
aurora.exe --engine=servo    "http://127.0.0.1:8765/page.html?name=servo"
aurora.exe --engine=webview2 "http://127.0.0.1:8765/page.html?name=webview2"
python analyze.py www                        # needs both www/report-*.json
```

Each run writes `www/report-<name>.json` within a second or two; close the
browser afterwards. The checks use `CSS.supports()`, so they measure what the
engine *parses*, not whether layout and painting are correct.
