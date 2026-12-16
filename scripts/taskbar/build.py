"""生成独立的 Windhawk 本地模块，不修改系统或 Island 构建。"""

from hashlib import sha256
from pathlib import Path
from urllib.request import urlopen

HERE = Path(__file__).resolve().parent
REV = "1bd79d42195b1c91f64d749df0d0f12698905957"
URL = f"https://raw.githubusercontent.com/ramensoftware/windhawk-mods/{REV}/mods/taskbar-margin.wh.cpp"
with urlopen(URL, timeout=30) as response:
    data = response.read()
if sha256(data).hexdigest() != "5070bffa9391decb121fde18d1a1edac6fc86e3ebf9f10a3e74acf373f11d2bf":
    raise ValueError("Taskbar Margin 源码校验失败")
upstream = data.decode().splitlines(keepends=True)


def lines(first, last):
    return "".join(upstream[first - 1:last])


# 固定版本只取许可、XAML 访问、符号解析和任务栏创建通知，不引入原模块的设置及跳转菜单偏移。
helpers = lines(17, 21) + lines(201, 221) + lines(252, 252) + lines(299, 482)
# 不支持的 XAML 宿主或尚未初始化的任务栏都放弃占位，不猜测字段偏移。
helpers = (
    helpers.replace("!taskbarHostSharedPtr[0] && !taskbarHostSharedPtr[1]", "!taskbarHostSharedPtr[1]")
    .replace('Wh_Log(L"Unsupported TaskbarHost::FrameHeight");',
             "std__Ref_count_base__Decref_Original(taskbarHostSharedPtr[1]); return nullptr;")
    .replace("taskbarElementIUnknown->QueryInterface", "if (taskbarElementIUnknown) taskbarElementIUnknown->QueryInterface")
    .replace("void *taskBandForTaskListWndSite =", "if (!taskBand) return nullptr;\n    void *taskBandForTaskListWndSite =")
)
symbols = lines(1294, 1328) + lines(1334, 1343)
startup = lines(1161, 1293) + symbols + lines(1393, 1396) + lines(1399, 1447)

source = (HERE / "island-taskbar.cpp.in").read_text(encoding="utf-8")
output = HERE.parents[1] / "target" / "island-taskbar.wh.cpp"
output.parent.mkdir(exist_ok=True)
output.write_text(source.replace("// @helpers", helpers).replace("// @startup", startup),
                  encoding="utf-8", newline="\n")
print(output)
