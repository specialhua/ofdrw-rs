#!/bin/bash
# 准备对比数据：上游样本、Java OFDRW 转出的 PDF。需要 curl、python3、JDK 11 以上。
# 用法: prepare.sh [数据目录]，默认 target/baseline
set -euo pipefail
# 连接卡住（20 秒内低于 1 KB/s）也算失败并重试
fetch() {
    curl -fsSL --retry 8 --retry-all-errors --connect-timeout 15 --speed-limit 1024 --speed-time 20 "$@"
}

HERE="$(cd "$(dirname "$0")" && pwd)"
DATA="${1:-$HERE/../../target/baseline}"
OFDRW_VERSION="2.5.3"
mkdir -p "$DATA/jars" "$DATA/samples" "$DATA/reader"
DATA="$(cd "$DATA" && pwd)"

if [ ! -d "$DATA/ofdrw" ]; then
    fetch -o "$DATA/ofdrw.tar.gz" \
        "https://github.com/ofdrw/ofdrw/archive/refs/tags/$OFDRW_VERSION.tar.gz"
    mkdir "$DATA/ofdrw.part"
    tar xzf "$DATA/ofdrw.tar.gz" -C "$DATA/ofdrw.part" --strip-components 1
    mv "$DATA/ofdrw.part" "$DATA/ofdrw"
    rm "$DATA/ofdrw.tar.gz"
fi

# 文件名取仓库内路径，内容相同的样本只留一份
python3 -I - "$DATA" <<'PY'
import hashlib, pathlib, shutil, sys
data = pathlib.Path(sys.argv[1])
root = data / "ofdrw"
seen = set()
match = root / "ofdrw-converter/src/test/resources/pdf-match"
files = sorted(root.glob("*/src/test/resources/**/*.ofd"), key=lambda p: (match not in p.parents, str(p)))
for path in files:
    digest = hashlib.sha256(path.read_bytes()).digest()
    if digest in seen:
        continue
    seen.add(digest)
    parts = path.relative_to(root).parts
    name = "__".join((parts[0].replace("ofdrw-", ""),) + parts[4:])
    shutil.copyfile(path, data / "samples" / name)
    reference = path.with_suffix(".pdf")
    if match in path.parents and reference.exists():
        shutil.copyfile(reference, data / "reader" / (name[:-4] + ".pdf"))
print(len(seen), "samples")
PY

while read -r path; do
    file="$DATA/jars/$(basename "$path")"
    [ -s "$file" ] && continue
    fetch -o "$file.part" "https://repo1.maven.org/maven2/$path"
    mv "$file.part" "$file"
done < "$HERE/java/jars.txt"

mkdir -p "$DATA/classes"
javac -encoding UTF-8 -cp "$DATA/jars/*" -d "$DATA/classes" "$HERE/java/BatchToPdf.java"
java -Dfile.encoding=UTF-8 -cp "$DATA/jars/*:$DATA/classes" BatchToPdf "$DATA/samples" "$DATA/java" > "$DATA/java.log" 2>&1
echo "Java: $(grep -c $'\tok$' "$DATA/java/java.tsv") ok, $(grep -vc $'\tok$' "$DATA/java/java.tsv") failed"
