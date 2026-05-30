using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.IO.Pipes;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using System.Windows.Automation;
using System.Windows.Forms;

var jsonOptions = new JsonSerializerOptions
{
    PropertyNamingPolicy = JsonNamingPolicy.CamelCase,
    WriteIndented = false
};

try
{
    var command = args.Length > 0 ? args[0] : "health";
    if (command == "serve-named-pipe")
    {
        await ServeNamedPipe(RequireValue(args, "--name"), jsonOptions);
        return 0;
    }

    object payload = ExecuteCommand(command, args, "exec-probe");
    Console.OutputEncoding = Encoding.UTF8;
    Console.WriteLine(JsonSerializer.Serialize(payload, jsonOptions));
    return payload is ErrorPayload ? 2 : 0;
}
catch (Exception ex)
{
    Console.OutputEncoding = Encoding.UTF8;
    Console.WriteLine(JsonSerializer.Serialize(new ErrorPayload(false, "provider_unavailable", ex.Message), jsonOptions));
    return 1;
}

static object ExecuteCommand(string command, string[] args, string mode)
{
    return command switch
    {
        "health" => Health(mode),
        "window.list" => WindowList(ParseInt(args, "--limit", 50), HasFlag(args, "--include-untitled"), mode),
        "window.active" => WindowActive(mode),
        "clipboard.get" => ClipboardGet(ParseInt(args, "--max-chars", 200000), HasFlag(args, "--include-text"), mode),
        "screenshot.capture" => ScreenshotCapture(RequireValue(args, "--output"), OptionalValue(args, "--window-handle-hash"), mode),
        "uia.find" => UiaFind(
            OptionalValue(args, "--name"),
            OptionalValue(args, "--automation-id"),
            OptionalValue(args, "--control-type"),
            OptionalValue(args, "--class-name"),
            OptionalValue(args, "--window-handle-hash"),
            ParseInt(args, "--timeout-ms", 800),
            mode),
        "uia.invoke" => UiaInvoke(
            OptionalValue(args, "--name"),
            OptionalValue(args, "--automation-id"),
            OptionalValue(args, "--control-type"),
            OptionalValue(args, "--class-name"),
            OptionalValue(args, "--window-handle-hash"),
            OptionalValue(args, "--runtime-id-hash"),
            ParseInt(args, "--timeout-ms", 800),
            mode),
        "uia.scroll" => UiaScroll(
            OptionalValue(args, "--name"),
            OptionalValue(args, "--automation-id"),
            OptionalValue(args, "--control-type"),
            OptionalValue(args, "--class-name"),
            OptionalValue(args, "--window-handle-hash"),
            OptionalValue(args, "--runtime-id-hash"),
            OptionalValue(args, "--direction") ?? "down",
            ParseInt(args, "--amount", 3),
            ParseInt(args, "--timeout-ms", 800),
            mode),
        _ => new ErrorPayload(false, "validation_failed", $"Unknown command: {command}")
    };
}

static async Task ServeNamedPipe(string pipeName, JsonSerializerOptions jsonOptions)
{
    await using var pipe = new NamedPipeServerStream(
        pipeName,
        PipeDirection.InOut,
        1,
        PipeTransmissionMode.Byte,
        PipeOptions.Asynchronous);

    await pipe.WaitForConnectionAsync();
    using var reader = new StreamReader(pipe, Encoding.UTF8, leaveOpen: true);
    await using var writer = new StreamWriter(pipe, new UTF8Encoding(false), leaveOpen: true) { AutoFlush = true };

    while (pipe.IsConnected)
    {
        var line = await reader.ReadLineAsync();
        if (line is null)
        {
            break;
        }

        object payload;
        try
        {
            using var document = JsonDocument.Parse(line);
            var root = document.RootElement;
            var command = root.TryGetProperty("command", out var commandElement)
                ? commandElement.GetString() ?? ""
                : "";

            if (command == "shutdown")
            {
                payload = new
                {
                    ok = true,
                    provider = "windows-host",
                    mode = "named-pipe",
                    shutdown = true
                };
                await writer.WriteLineAsync(JsonSerializer.Serialize(payload, jsonOptions));
                break;
            }

            payload = ExecuteNamedPipeCommand(command, root);
        }
        catch (Exception ex)
        {
            payload = new ErrorPayload(false, "provider_unavailable", ex.Message);
        }

        await writer.WriteLineAsync(JsonSerializer.Serialize(payload, jsonOptions));
    }
}

static object ExecuteNamedPipeCommand(string command, JsonElement root)
{
    var args = root.TryGetProperty("args", out var argsElement) && argsElement.ValueKind == JsonValueKind.Object
        ? argsElement
        : default;

    return command switch
    {
        "health" => Health("named-pipe"),
        "window.list" => WindowList(ReadInt(args, "limit", 50), ReadBool(args, "includeUntitled", false), "named-pipe"),
        "window.active" => WindowActive("named-pipe"),
        "clipboard.get" => ClipboardGet(ReadInt(args, "maxChars", 200000), ReadBool(args, "includeText", false), "named-pipe"),
        "screenshot.capture" => ScreenshotCapture(
            ReadString(args, "output") ?? throw new ArgumentException("args.output is required."),
            ReadString(args, "windowHandleHash"),
            "named-pipe"),
        "uia.find" => UiaFind(
            ReadString(args, "name"),
            ReadString(args, "automationId"),
            ReadString(args, "controlType"),
            ReadString(args, "className"),
            ReadString(args, "windowHandleHash"),
            ReadInt(args, "timeoutMs", 800),
            "named-pipe"),
        "uia.invoke" => UiaInvoke(
            ReadString(args, "name"),
            ReadString(args, "automationId"),
            ReadString(args, "controlType"),
            ReadString(args, "className"),
            ReadString(args, "windowHandleHash"),
            ReadString(args, "runtimeIdHash"),
            ReadInt(args, "timeoutMs", 800),
            "named-pipe"),
        "uia.scroll" => UiaScroll(
            ReadString(args, "name"),
            ReadString(args, "automationId"),
            ReadString(args, "controlType"),
            ReadString(args, "className"),
            ReadString(args, "windowHandleHash"),
            ReadString(args, "runtimeIdHash"),
            ReadString(args, "direction") ?? "down",
            ReadInt(args, "amount", 3),
            ReadInt(args, "timeoutMs", 800),
            "named-pipe"),
        _ => new ErrorPayload(false, "validation_failed", $"Unknown command: {command}")
    };
}

static object Health(string mode)
{
    return new
    {
        ok = true,
        provider = "windows-host",
        mode,
        pid = Environment.ProcessId,
        framework = RuntimeInformation.FrameworkDescription,
        os = RuntimeInformation.OSDescription,
        arch = RuntimeInformation.ProcessArchitecture.ToString(),
        startedAt = DateTimeOffset.UtcNow
    };
}

static object WindowList(int limit, bool includeUntitled, string mode)
{
    var windows = new List<object>();
    foreach (var process in Process.GetProcesses())
    {
        if (windows.Count >= Math.Clamp(limit, 1, 200))
        {
            break;
        }

        IntPtr handle;
        try
        {
            handle = process.MainWindowHandle;
            if (handle == IntPtr.Zero)
            {
                continue;
            }
        }
        catch
        {
            continue;
        }

        var title = Safe(() => process.MainWindowTitle, "");
        if (!includeUntitled && string.IsNullOrWhiteSpace(title))
        {
            continue;
        }

        windows.Add(WindowInfo(handle, process, title));
    }

    return new
    {
        ok = true,
        provider = "windows-host",
        mode,
        windows,
        count = windows.Count
    };
}

static object WindowActive(string mode)
{
    var handle = Native.GetForegroundWindow();
    if (handle == IntPtr.Zero)
    {
        return new
        {
            ok = true,
            provider = "windows-host",
            mode,
            active = (object?)null,
            lastInputAgeMs = LastInputAgeMs(),
            permissionBoundary = "unknown"
        };
    }

    _ = Native.GetWindowThreadProcessId(handle, out var processId);
    Process? process = null;
    try
    {
        process = Process.GetProcessById((int)processId);
    }
    catch
    {
        // Foreground window can disappear while probing.
    }

    return new
    {
        ok = true,
        provider = "windows-host",
        mode,
        active = process is null ? null : WindowInfo(handle, process, Safe(() => process.MainWindowTitle, "")),
        lastInputAgeMs = LastInputAgeMs(),
        permissionBoundary = "unknown"
    };
}

static object ClipboardGet(int maxChars, bool includeText, string mode)
{
    var safeMax = Math.Clamp(maxChars, 0, 200000);
    var thread = new Thread(() => { });
    string text = "";
    Exception? failure = null;
    thread = new Thread(() =>
    {
        try
        {
            text = Clipboard.ContainsText() ? Clipboard.GetText(TextDataFormat.UnicodeText) : "";
        }
        catch (Exception ex)
        {
            failure = ex;
        }
    });
    thread.SetApartmentState(ApartmentState.STA);
    thread.Start();
    thread.Join();

    if (failure is not null)
    {
        throw failure;
    }

    var payload = new Dictionary<string, object?>
    {
        ["type"] = "text",
        ["length"] = text.Length
    };
    if (includeText)
    {
        payload["text"] = text[..Math.Min(text.Length, safeMax)];
    }

    return new
    {
        ok = true,
        provider = "windows-host",
        mode,
        clipboard = payload
    };
}

static object ScreenshotCapture(string outputPath, string? windowHandleHash, string mode)
{
    Directory.CreateDirectory(Path.GetDirectoryName(Path.GetFullPath(outputPath))!);

    IntPtr targetHandle = IntPtr.Zero;
    Native.Rect targetRect = default;
    var hasTarget = !string.IsNullOrWhiteSpace(windowHandleHash);
    var minimized = false;
    if (!hasTarget)
    {
        return new ErrorPayload(false, "validation_failed", "screenshot.capture requires windowHandleHash.");
    }
    if (hasTarget)
    {
        targetHandle = FindWindowHandleByHash(windowHandleHash!);
        if (targetHandle == IntPtr.Zero)
        {
            return new ErrorPayload(false, "target_not_found", "windowHandleHash did not match a current top-level window.");
        }

        _ = Native.GetWindowRect(targetHandle, out targetRect);
        minimized = Native.IsIconic(targetHandle);
    }

    Rectangle bounds;
    string captureMethod;
    bool captureReliable;
    bool fallbackRequired;
    string windowState;
    if (minimized)
    {
        bounds = new Rectangle(targetRect.Left, targetRect.Top, Math.Max(0, targetRect.Right - targetRect.Left), Math.Max(0, targetRect.Bottom - targetRect.Top));
        captureMethod = "minimized-window-metadata-only";
        captureReliable = false;
        fallbackRequired = true;
        windowState = "minimized";
        using var bitmap = new Bitmap(1, 1);
        bitmap.SetPixel(0, 0, Color.Transparent);
        bitmap.Save(outputPath, System.Drawing.Imaging.ImageFormat.Png);
    }
    else
    {
        bounds = hasTarget
            ? new Rectangle(targetRect.Left, targetRect.Top, Math.Max(1, targetRect.Right - targetRect.Left), Math.Max(1, targetRect.Bottom - targetRect.Top))
            : SystemInformation.VirtualScreen;
        captureMethod = hasTarget ? "desktop-copy-from-screen-target-visible" : "desktop-copy-from-screen";
        captureReliable = false;
        fallbackRequired = true;
        windowState = "visible";
        using var bitmap = new Bitmap(bounds.Width, bounds.Height);
        using var graphics = Graphics.FromImage(bitmap);
        graphics.CopyFromScreen(bounds.Left, bounds.Top, 0, 0, bitmap.Size);
        bitmap.Save(outputPath, System.Drawing.Imaging.ImageFormat.Png);
    }

    var file = new FileInfo(outputPath);
    return new
    {
        ok = true,
        provider = "windows-host",
        mode,
        path = file.FullName,
        bytes = file.Length,
        width = bounds.Width,
        height = bounds.Height,
        left = bounds.Left,
        top = bounds.Top,
        captureMethod,
        captureReliable,
        fallbackRequired,
        windowState,
        windowHandleHash = hasTarget ? windowHandleHash : null
    };
}

static object UiaFind(
    string? name,
    string? automationId,
    string? controlType,
    string? className,
    string? windowHandleHash,
    int timeoutMs,
    string mode)
{
    var started = Stopwatch.StartNew();
    var condition = BuildUiaCondition(name, automationId, controlType, className);
    AutomationElement? match = null;
    AutomationElement? root = null;
    var rootScope = "none";
    var targetScope = string.IsNullOrWhiteSpace(windowHandleHash) ? "foreground-or-root" : "window";

    while (started.ElapsedMilliseconds <= Math.Clamp(timeoutMs, 50, 5000))
    {
        foreach (var candidateRoot in ResolveUiaRoots(windowHandleHash))
        {
            root = candidateRoot.Element;
            rootScope = candidateRoot.RootScope;
            targetScope = candidateRoot.TargetScope;
            match = candidateRoot.Element.FindFirst(TreeScope.Descendants, condition);
            if (match is not null)
            {
                break;
            }
        }

        if (match is not null)
        {
            break;
        }

        Thread.Sleep(25);
    }

    if (match is null)
    {
        return new ErrorPayload(false, "target_not_found", "No UIA element matched the query within the timeout.");
    }

    return new
    {
        ok = true,
        provider = "windows-host",
        mode,
        route = "uia",
        target = UiaTargetInfo(match, root ?? AutomationElement.RootElement, windowHandleHash, rootScope, targetScope),
        latencyMs = started.ElapsedMilliseconds
    };
}

static object UiaInvoke(
    string? name,
    string? automationId,
    string? controlType,
    string? className,
    string? windowHandleHash,
    string? runtimeIdHash,
    int timeoutMs,
    string mode)
{
    var find = UiaFind(name, automationId, controlType, className, windowHandleHash, timeoutMs, mode);
    if (find is ErrorPayload)
    {
        return find;
    }

    var target = ExtractTarget(find);
    var condition = BuildUiaCondition(name, automationId, controlType, className);
    var element = FindFirstAcrossRoots(windowHandleHash, condition, runtimeIdHash);
    if (element is null)
    {
        return new ErrorPayload(false, "stale_target", "UIA target disappeared before invocation.");
    }

    var currentRuntimeIdHash = RuntimeIdHash(element);
    if (!string.IsNullOrWhiteSpace(runtimeIdHash) && !string.Equals(runtimeIdHash, currentRuntimeIdHash, StringComparison.OrdinalIgnoreCase))
    {
        return new ErrorPayload(false, "stale_target", "UIA target runtime id changed before invocation.");
    }

    var pattern = InvokeLowImpactPattern(element);
    if (pattern is null)
    {
        return new ErrorPayload(false, "intrusive_fallback_required", "UIA element does not expose a supported semantic action pattern.");
    }

    return new
    {
        ok = true,
        provider = "windows-host",
        mode,
        route = "uia",
        action = "invoke",
        pattern,
        pointerMoved = false,
        foregroundChanged = false,
        target
    };
}

static object UiaScroll(
    string? name,
    string? automationId,
    string? controlType,
    string? className,
    string? windowHandleHash,
    string? runtimeIdHash,
    string direction,
    int amount,
    int timeoutMs,
    string mode)
{
    var find = UiaFind(name, automationId, controlType, className, windowHandleHash, timeoutMs, mode);
    if (find is ErrorPayload)
    {
        return find;
    }

    var target = ExtractTarget(find);
    var condition = BuildUiaCondition(name, automationId, controlType, className);
    var element = FindFirstAcrossRoots(windowHandleHash, condition, runtimeIdHash);
    if (element is null)
    {
        return new ErrorPayload(false, "stale_target", "UIA target disappeared before scroll.");
    }

    var currentRuntimeIdHash = RuntimeIdHash(element);
    if (!string.IsNullOrWhiteSpace(runtimeIdHash) && !string.Equals(runtimeIdHash, currentRuntimeIdHash, StringComparison.OrdinalIgnoreCase))
    {
        return new ErrorPayload(false, "stale_target", "UIA target runtime id changed before scroll.");
    }

    if (!element.TryGetCurrentPattern(ScrollPattern.Pattern, out var scroll))
    {
        return new ErrorPayload(false, "intrusive_fallback_required", "UIA element does not expose ScrollPattern.");
    }

    var pattern = (ScrollPattern)scroll;
    var steps = Math.Clamp(amount, 1, 20);
    var horizontal = ScrollAmount.NoAmount;
    var vertical = ScrollAmount.NoAmount;
    if (string.Equals(direction, "up", StringComparison.OrdinalIgnoreCase))
    {
        vertical = ScrollAmount.SmallDecrement;
    }
    else if (string.Equals(direction, "down", StringComparison.OrdinalIgnoreCase))
    {
        vertical = ScrollAmount.SmallIncrement;
    }
    else if (string.Equals(direction, "left", StringComparison.OrdinalIgnoreCase))
    {
        horizontal = ScrollAmount.SmallDecrement;
    }
    else if (string.Equals(direction, "right", StringComparison.OrdinalIgnoreCase))
    {
        horizontal = ScrollAmount.SmallIncrement;
    }
    else
    {
        return new ErrorPayload(false, "validation_failed", $"Unsupported scroll direction: {direction}");
    }

    for (var i = 0; i < steps; i++)
    {
        pattern.Scroll(horizontal, vertical);
    }

    return new
    {
        ok = true,
        provider = "windows-host",
        mode,
        route = "uia",
        action = "scroll",
        pattern = "ScrollPattern",
        direction,
        amount = steps,
        pointerMoved = false,
        foregroundChanged = false,
        target
    };
}

static IEnumerable<(AutomationElement Element, string RootScope, string TargetScope)> ResolveUiaRoots(string? windowHandleHash)
{
    if (!string.IsNullOrWhiteSpace(windowHandleHash))
    {
        var handle = FindWindowHandleByHash(windowHandleHash);
        if (handle == IntPtr.Zero)
        {
            throw new ArgumentException("windowHandleHash did not match a current top-level window.");
        }

        yield return (AutomationElement.FromHandle(handle), "window", "window");
        yield break;
    }

    var foreground = Native.GetForegroundWindow();
    if (foreground != IntPtr.Zero)
    {
        yield return (AutomationElement.FromHandle(foreground), "foreground", "foreground-or-root");
    }

    yield return (AutomationElement.RootElement, "desktop-root", "foreground-or-root");
}

static AutomationElement? FindFirstAcrossRoots(string? windowHandleHash, Condition condition, string? runtimeIdHash = null)
{
    foreach (var candidateRoot in ResolveUiaRoots(windowHandleHash))
    {
        var root = candidateRoot.Element;
        if (!string.IsNullOrWhiteSpace(runtimeIdHash))
        {
            var matches = root.FindAll(TreeScope.Descendants, condition);
            foreach (AutomationElement match in matches)
            {
                if (string.Equals(RuntimeIdHash(match), runtimeIdHash, StringComparison.OrdinalIgnoreCase))
                {
                    return match;
                }
            }

            continue;
        }

        var element = root.FindFirst(TreeScope.Descendants, condition);
        if (element is not null)
        {
            return element;
        }
    }

    return null;
}

static Condition BuildUiaCondition(string? name, string? automationId, string? controlType, string? className)
{
    var conditions = new List<Condition>();
    if (!string.IsNullOrWhiteSpace(name))
    {
        conditions.Add(new PropertyCondition(AutomationElement.NameProperty, name));
    }

    if (!string.IsNullOrWhiteSpace(automationId))
    {
        conditions.Add(new PropertyCondition(AutomationElement.AutomationIdProperty, automationId));
    }

    if (!string.IsNullOrWhiteSpace(className))
    {
        conditions.Add(new PropertyCondition(AutomationElement.ClassNameProperty, className));
    }

    var parsedControlType = ParseControlType(controlType);
    if (parsedControlType is not null)
    {
        conditions.Add(new PropertyCondition(AutomationElement.ControlTypeProperty, parsedControlType));
    }

    return conditions.Count switch
    {
        0 => Condition.TrueCondition,
        1 => conditions[0],
        _ => new AndCondition(conditions.ToArray())
    };
}

static ControlType? ParseControlType(string? value)
{
    if (string.IsNullOrWhiteSpace(value))
    {
        return null;
    }

    var normalized = value.Replace("ControlType.", "", StringComparison.OrdinalIgnoreCase).Replace(" ", "", StringComparison.OrdinalIgnoreCase);
    foreach (var field in typeof(ControlType).GetFields(System.Reflection.BindingFlags.Public | System.Reflection.BindingFlags.Static))
    {
        if (!string.Equals(field.Name, normalized, StringComparison.OrdinalIgnoreCase))
        {
            continue;
        }

        return field.GetValue(null) as ControlType;
    }

    foreach (var property in typeof(ControlType).GetProperties(System.Reflection.BindingFlags.Public | System.Reflection.BindingFlags.Static))
    {
        if (!string.Equals(property.Name, normalized, StringComparison.OrdinalIgnoreCase))
        {
            continue;
        }

        return property.GetValue(null) as ControlType;
    }

    throw new ArgumentException($"Unsupported UIA control type: {value}");
}

static object UiaTargetInfo(AutomationElement element, AutomationElement root, string? windowHandleHash, string rootScope, string targetScope)
{
    var current = element.Current;
    var rect = current.BoundingRectangle;
    var runtimeIdHash = RuntimeIdHash(element);
    return new
    {
        targetId = $"uia:{runtimeIdHash}",
        name = SafeUia(() => current.Name, ""),
        automationId = SafeUia(() => current.AutomationId, ""),
        className = SafeUia(() => current.ClassName, ""),
        controlType = SafeUia(() => current.ControlType.ProgrammaticName.Replace("ControlType.", "", StringComparison.OrdinalIgnoreCase), ""),
        processId = SafeUia(() => current.ProcessId, 0),
        runtimeIdHash,
        rootRuntimeIdHash = RuntimeIdHash(root),
        windowHandleHash,
        rootScope,
        targetScope,
        captureReliable = !string.IsNullOrWhiteSpace(windowHandleHash),
        bounds = new
        {
            left = rect.Left,
            top = rect.Top,
            width = Math.Max(0, rect.Width),
            height = Math.Max(0, rect.Height)
        },
        isEnabled = SafeUia(() => current.IsEnabled, false),
        isOffscreen = SafeUia(() => current.IsOffscreen, true),
        supportedPatterns = SupportedPatternNames(element)
    };
}

static string? InvokeLowImpactPattern(AutomationElement element)
{
    if (element.TryGetCurrentPattern(InvokePattern.Pattern, out var invoke))
    {
        ((InvokePattern)invoke).Invoke();
        return "InvokePattern";
    }

    if (element.TryGetCurrentPattern(SelectionItemPattern.Pattern, out var selectionItem))
    {
        ((SelectionItemPattern)selectionItem).Select();
        return "SelectionItemPattern";
    }

    if (element.TryGetCurrentPattern(ExpandCollapsePattern.Pattern, out var expandCollapse))
    {
        var pattern = (ExpandCollapsePattern)expandCollapse;
        if (pattern.Current.ExpandCollapseState == ExpandCollapseState.Collapsed)
        {
            pattern.Expand();
            return "ExpandCollapsePattern.Expand";
        }

        pattern.Collapse();
        return "ExpandCollapsePattern.Collapse";
    }

    return null;
}

static string[] SupportedPatternNames(AutomationElement element)
{
    return element.GetSupportedPatterns()
        .Select(pattern => pattern.ProgrammaticName.Replace("PatternIdentifiers.", "", StringComparison.OrdinalIgnoreCase).Replace("Pattern", "", StringComparison.OrdinalIgnoreCase))
        .OrderBy(name => name, StringComparer.OrdinalIgnoreCase)
        .ToArray();
}

static string RuntimeIdHash(AutomationElement element)
{
    try
    {
        var runtimeId = element.GetRuntimeId();
        return HashText(string.Join(",", runtimeId));
    }
    catch
    {
        return HashText(Guid.NewGuid().ToString("N"));
    }
}

static IntPtr FindWindowHandleByHash(string windowHandleHash)
{
    foreach (var process in Process.GetProcesses())
    {
        IntPtr handle;
        try
        {
            handle = process.MainWindowHandle;
        }
        catch
        {
            continue;
        }

        if (handle != IntPtr.Zero && string.Equals(HashHandle(handle), windowHandleHash, StringComparison.OrdinalIgnoreCase))
        {
            return handle;
        }
    }

    return IntPtr.Zero;
}

static object ExtractTarget(object findPayload)
{
    return findPayload.GetType().GetProperty("target")?.GetValue(findPayload) ?? new { };
}

static object WindowInfo(IntPtr handle, Process process, string title)
{
    _ = Native.GetWindowRect(handle, out var rect);
    var minimized = Native.IsIconic(handle);
    var maximized = Native.IsZoomed(handle);
    return new
    {
        processId = process.Id,
        processName = Safe(() => process.ProcessName, ""),
        title,
        handleHash = HashHandle(handle),
        bounds = new
        {
            left = rect.Left,
            top = rect.Top,
            width = Math.Max(0, rect.Right - rect.Left),
            height = Math.Max(0, rect.Bottom - rect.Top)
        },
        windowState = minimized ? "minimized" : "unknown",
        minimized,
        maximized,
        integrityHint = "unknown"
    };
}

static long? LastInputAgeMs()
{
    var info = new Native.LastInputInfo { CbSize = (uint)Marshal.SizeOf<Native.LastInputInfo>() };
    if (!Native.GetLastInputInfo(ref info))
    {
        return null;
    }

    var tick = unchecked((uint)Environment.TickCount);
    return tick >= info.DwTime ? tick - info.DwTime : null;
}

static string HashHandle(IntPtr handle)
{
    return HashText(handle.ToInt64().ToString());
}

static string HashText(string text)
{
    var bytes = SHA256.HashData(Encoding.UTF8.GetBytes(text));
    return Convert.ToHexString(bytes).ToLowerInvariant()[..16];
}

static string Safe(Func<string> action, string fallback)
{
    try
    {
        return action();
    }
    catch
    {
        return fallback;
    }
}

static T SafeUia<T>(Func<T> action, T fallback)
{
    try
    {
        return action();
    }
    catch
    {
        return fallback;
    }
}

static int ParseInt(string[] args, string name, int fallback)
{
    var value = OptionalValue(args, name);
    return int.TryParse(value, out var parsed) ? parsed : fallback;
}

static bool HasFlag(string[] args, string name)
{
    return args.Contains(name, StringComparer.OrdinalIgnoreCase);
}

static string RequireValue(string[] args, string name)
{
    return OptionalValue(args, name) ?? throw new ArgumentException($"{name} is required.");
}

static string? OptionalValue(string[] args, string name)
{
    for (var i = 0; i < args.Length - 1; i++)
    {
        if (string.Equals(args[i], name, StringComparison.OrdinalIgnoreCase))
        {
            return args[i + 1];
        }
    }
    return null;
}

static int ReadInt(JsonElement args, string name, int fallback)
{
    return args.ValueKind == JsonValueKind.Object
        && args.TryGetProperty(name, out var value)
        && value.TryGetInt32(out var parsed)
            ? parsed
            : fallback;
}

static bool ReadBool(JsonElement args, string name, bool fallback)
{
    return args.ValueKind == JsonValueKind.Object
        && args.TryGetProperty(name, out var value)
        && (value.ValueKind == JsonValueKind.True || value.ValueKind == JsonValueKind.False)
            ? value.GetBoolean()
            : fallback;
}

static string? ReadString(JsonElement args, string name)
{
    return args.ValueKind == JsonValueKind.Object
        && args.TryGetProperty(name, out var value)
        && value.ValueKind == JsonValueKind.String
            ? value.GetString()
            : null;
}

internal sealed record ErrorPayload(bool Ok, string Code, string Message);

internal static partial class Native
{
    [DllImport("user32.dll")]
    internal static extern IntPtr GetForegroundWindow();

    [DllImport("user32.dll")]
    internal static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint processId);

    [DllImport("user32.dll")]
    internal static extern bool IsIconic(IntPtr hWnd);

    [DllImport("user32.dll")]
    internal static extern bool IsZoomed(IntPtr hWnd);

    [DllImport("user32.dll")]
    internal static extern bool GetWindowRect(IntPtr hWnd, out Rect rect);

    [DllImport("user32.dll")]
    internal static extern bool GetLastInputInfo(ref LastInputInfo info);

    [StructLayout(LayoutKind.Sequential)]
    internal struct Rect
    {
        public int Left;
        public int Top;
        public int Right;
        public int Bottom;
    }

    [StructLayout(LayoutKind.Sequential)]
    internal struct LastInputInfo
    {
        public uint CbSize;
        public uint DwTime;
    }
}
