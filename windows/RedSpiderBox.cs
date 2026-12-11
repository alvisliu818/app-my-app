// RedSpiderBox —— 把「霸屏」程序的全屏窗口塞进一个普通窗口里，让它霸不了屏。
//
// 原理：枚举目标进程的顶层窗口，认出「覆盖整块显示器 + 无边框（WS_POPUP / 无 WS_CAPTION）」的那个，
// 把窗口风格改成 WS_CHILD，再用 SetParent 认到本程序的宿主窗口上，之后按宿主客户区大小摆放。
// 子窗口在物理上无法越出宿主客户区，所以它再怎么“全屏”也只能待在这个框里。
// 120ms 守护循环反复校验：窗口被重建、样式被改回 POPUP、父窗口被摘掉、位置被摆回全屏，都会被重新套上。
//
// 编译（.NET Framework 4.x，系统自带 csc，零第三方依赖，必须 x86 与 32 位目标同位数）：
//   %WINDIR%\Microsoft.NET\Framework\v4.0.30319\csc.exe /target:winexe /platform:x86 ^
//     /out:RedSpiderBox.exe /r:System.Windows.Forms.dll /r:System.Drawing.dll RedSpiderBox.cs
//
// 用法：
//   RedSpiderBox.exe                                默认包 红蜘蛛（REDAgent.exe / RedEagle.Monitor …）
//   RedSpiderBox.exe --dir="D:\programs\Red Spider" 按安装目录匹配，改名/多进程也能认
//   RedSpiderBox.exe --target=REDAgent,xxx          只按进程名匹配
//   RedSpiderBox.exe --clamp                        备选模式：不塞进本窗口，只去边框+加标题栏+限定位置
//   RedSpiderBox.exe --topmost                      宿主窗口置顶
//   RedSpiderBox.exe --w=1200 --h=675 --x=100 --y=100
//   热键：Ctrl+Alt+Shift+R 暂停/恢复（放行）  Ctrl+Alt+Shift+T 置顶  Ctrl+Alt+Shift+X 还原并退出

using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.Globalization;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Windows.Forms;

namespace RedSpiderBox
{
    internal static class Win32
    {
        public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);

        [StructLayout(LayoutKind.Sequential)]
        public struct RECT
        {
            public int Left, Top, Right, Bottom;
            public int Width { get { return Right - Left; } }
            public int Height { get { return Bottom - Top; } }
        }

        [StructLayout(LayoutKind.Sequential)]
        public struct MONITORINFO
        {
            public int cbSize;
            public RECT rcMonitor;
            public RECT rcWork;
            public uint dwFlags;
        }

        public const int GWL_STYLE = -16;
        public const int GWL_EXSTYLE = -20;

        public const int WS_CAPTION = 0x00C00000;
        public const int WS_CHILD = 0x40000000;
        public const int WS_POPUP = unchecked((int)0x80000000);
        public const int WS_VISIBLE = 0x10000000;
        public const int WS_CLIPSIBLINGS = 0x04000000;
        public const int WS_CLIPCHILDREN = 0x02000000;
        public const int WS_THICKFRAME = 0x00040000;
        public const int WS_SYSMENU = 0x00080000;
        public const int WS_MINIMIZEBOX = 0x00020000;
        public const int WS_MAXIMIZEBOX = 0x00010000;
        public const int WS_DISABLED = 0x08000000;

        public const int WS_EX_TOPMOST = 0x00000008;
        public const int WS_EX_WINDOWEDGE = 0x00000100;
        public const int WS_EX_DLGMODALFRAME = 0x00000001;
        public const int WS_EX_APPWINDOW = 0x00040000;
        public const int WS_EX_MDICHILD = 0x00000040;

        public const uint SWP_NOACTIVATE = 0x0010;
        public const uint SWP_FRAMECHANGED = 0x0020;
        public const uint SWP_SHOWWINDOW = 0x0040;

        public static readonly IntPtr HWND_TOP = IntPtr.Zero;
        public static readonly IntPtr HWND_NOTOPMOST = new IntPtr(-2);

        public const uint MONITOR_DEFAULTTONEAREST = 2;
        public const uint GA_ROOT = 2;
        public const int SW_SHOWNOACTIVATE = 4;

        public const uint MOD_ALT = 0x0001;
        public const uint MOD_CONTROL = 0x0002;
        public const uint MOD_SHIFT = 0x0004;
        public const uint MOD_NOREPEAT = 0x4000;

        public const uint RDW_INVALIDATE = 0x0001;
        public const uint RDW_UPDATENOW = 0x0100;
        public const uint RDW_ALLCHILDREN = 0x0080;

        public const int WM_HOTKEY = 0x0312;

        [DllImport("user32.dll")]
        public static extern bool EnumWindows(EnumWindowsProc lpEnumFunc, IntPtr lParam);
        [DllImport("user32.dll")]
        public static extern bool IsWindow(IntPtr hWnd);
        [DllImport("user32.dll")]
        public static extern bool IsWindowVisible(IntPtr hWnd);
        [DllImport("user32.dll")]
        public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint pid);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        public static extern int GetClassName(IntPtr hWnd, StringBuilder sb, int max);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        public static extern int GetWindowText(IntPtr hWnd, StringBuilder sb, int max);
        [DllImport("user32.dll")]
        public static extern int GetWindowLong(IntPtr hWnd, int index);
        [DllImport("user32.dll")]
        public static extern int SetWindowLong(IntPtr hWnd, int index, int value);
        [DllImport("user32.dll")]
        public static extern IntPtr SetParent(IntPtr child, IntPtr parent);
        [DllImport("user32.dll")]
        public static extern IntPtr GetParent(IntPtr hWnd);
        [DllImport("user32.dll")]
        public static extern IntPtr GetAncestor(IntPtr hWnd, uint flags);
        [DllImport("user32.dll")]
        public static extern bool GetWindowRect(IntPtr hWnd, out RECT rect);
        [DllImport("user32.dll")]
        public static extern bool MoveWindow(IntPtr hWnd, int x, int y, int w, int h, bool repaint);
        [DllImport("user32.dll")]
        public static extern bool SetWindowPos(IntPtr hWnd, IntPtr after, int x, int y, int cx, int cy, uint flags);
        [DllImport("user32.dll")]
        public static extern IntPtr MonitorFromWindow(IntPtr hWnd, uint flags);
        [DllImport("user32.dll", CharSet = CharSet.Unicode)]
        public static extern bool GetMonitorInfo(IntPtr monitor, ref MONITORINFO info);
        [DllImport("user32.dll")]
        public static extern bool RedrawWindow(IntPtr hWnd, IntPtr rect, IntPtr region, uint flags);
        [DllImport("user32.dll")]
        public static extern bool ClipCursor(IntPtr rect);
        [DllImport("user32.dll")]
        public static extern bool RegisterHotKey(IntPtr hWnd, int id, uint modifiers, uint vk);
        [DllImport("user32.dll")]
        public static extern bool UnregisterHotKey(IntPtr hWnd, int id);
        [DllImport("user32.dll")]
        public static extern bool SetForegroundWindow(IntPtr hWnd);
        [DllImport("user32.dll")]
        public static extern bool SetProcessDPIAware();
        [DllImport("user32.dll")]
        public static extern bool SetProcessDpiAwarenessContext(IntPtr ctx);

        public static void MakeDpiAware()
        {
            try
            {
                // PER_MONITOR_AWARE_V2，失败再退回系统级
                if (SetProcessDpiAwarenessContext(new IntPtr(-4))) return;
            }
            catch (EntryPointNotFoundException) { }
            catch (DllNotFoundException) { }
            try { SetProcessDPIAware(); } catch { }
        }
    }

    internal static class Log
    {
        static readonly object Gate = new object();
        static string _path;

        public static void Init(string dir)
        {
            try
            {
                _path = Path.Combine(dir, "redspiderbox.log");
                if (File.Exists(_path) && new FileInfo(_path).Length > 512 * 1024) File.Delete(_path);
            }
            catch { _path = null; }
        }

        public static void W(string msg)
        {
            if (_path == null) return;
            try
            {
                lock (Gate)
                {
                    File.AppendAllText(_path, DateTime.Now.ToString("MM-dd HH:mm:ss.fff") + "  " + msg + Environment.NewLine, Encoding.UTF8);
                }
            }
            catch { }
        }
    }

    internal sealed class Options
    {
        public readonly List<string> Names = new List<string> { "REDAgent", "RedEagle.Monitor", "repview", "edpaper", "PerformanceCheck" };
        public string Dir = "";
        public bool ClampMode;
        public bool Topmost;
        public bool TopmostSpecified;
        public bool StartMinimized;
        public Rectangle? Bounds;

        public static Options Parse(string[] args)
        {
            Options o = new Options();
            int x = int.MinValue, y = int.MinValue, w = -1, h = -1;

            foreach (string raw in args)
            {
                string key = raw, val = "";
                int eq = raw.IndexOf('=');
                if (eq > 0) { key = raw.Substring(0, eq); val = raw.Substring(eq + 1); }

                switch (key.ToLowerInvariant())
                {
                    case "--target":
                        o.Names.Clear();
                        foreach (string n in val.Split(new char[] { ',', ';' }, StringSplitOptions.RemoveEmptyEntries))
                            o.Names.Add(n.Trim());
                        break;
                    case "--dir":
                        o.Dir = val.Trim().Trim('"').TrimEnd('\\');
                        break;
                    case "--clamp":
                        o.ClampMode = true;
                        break;
                    case "--min":
                        o.StartMinimized = true;
                        break;
                    case "--topmost":
                        o.Topmost = true;
                        o.TopmostSpecified = true;
                        break;
                    case "--x": int.TryParse(val, out x); break;
                    case "--y": int.TryParse(val, out y); break;
                    case "--w": int.TryParse(val, out w); break;
                    case "--h": int.TryParse(val, out h); break;
                }
            }

            if (w > 100 && h > 100)
                o.Bounds = new Rectangle(x == int.MinValue ? 100 : x, y == int.MinValue ? 100 : y, w, h);

            return o;
        }
    }

    internal sealed class WrappedInfo
    {
        public IntPtr Hwnd;
        public int Style;
        public int ExStyle;
        public Win32.RECT Rect;
        public IntPtr Owner;
        public bool Clamped;      // true = clamp 模式（不 SetParent）
        public Rectangle ClampRect;
    }

    internal sealed class BoxForm : Form
    {
        const int HotkeyToggle = 0x51;
        const int HotkeyTopmost = 0x52;
        const int HotkeyQuit = 0x53;

        readonly Options _opt;
        readonly Dictionary<IntPtr, WrappedInfo> _wrapped = new Dictionary<IntPtr, WrappedInfo>();
        readonly Dictionary<uint, bool> _pidHit = new Dictionary<uint, bool>();
        readonly System.Windows.Forms.Timer _timer = new System.Windows.Forms.Timer();
        readonly Label _hint = new Label();

        readonly uint _ownPid;
        DateTime _lastScan = DateTime.MinValue;
        bool _enabled = true;
        string _lastSig = "";

        public BoxForm(Options opt)
        {
            _opt = opt;
            _ownPid = (uint)Process.GetCurrentProcess().Id;

            Text = "红蜘蛛窗口盒";
            Font = new Font("Microsoft YaHei UI", 9f);
            AutoScaleMode = AutoScaleMode.None;
            StartPosition = FormStartPosition.Manual;
            MinimumSize = new Size(480, 300);
            BackColor = Color.FromArgb(28, 30, 36);
            TopMost = opt.Topmost;
            try { Icon = Icon.ExtractAssociatedIcon(Application.ExecutablePath); } catch { }

            _hint.Dock = DockStyle.Fill;
            _hint.TextAlign = ContentAlignment.MiddleCenter;
            _hint.ForeColor = Color.FromArgb(200, 205, 215);
            _hint.BackColor = Color.FromArgb(28, 30, 36);
            _hint.Font = new Font("Microsoft YaHei UI", 10f);
            _hint.Text = "初始化…";
            Controls.Add(_hint);

            BuildMenu();
            LoadBounds();

            _timer.Interval = 120;
            _timer.Tick += delegate { SafeTick(); };
        }

        protected override bool ShowWithoutActivation
        {
            get { return true; }
        }

        void BuildMenu()
        {
            ContextMenuStrip menu = new ContextMenuStrip();
            menu.Items.Add("暂停 / 恢复包窗口  (Ctrl+Alt+Shift+R)", null, delegate { ToggleEnabled(); });
            menu.Items.Add("窗口置顶  (Ctrl+Alt+Shift+T)", null, delegate { ToggleTopmost(); });
            menu.Items.Add(new ToolStripSeparator());
            menu.Items.Add("还原所有窗口并退出  (Ctrl+Alt+Shift+X)", null, delegate { Close(); });
            ContextMenuStrip = menu;
            _hint.ContextMenuStrip = menu;
        }

        void LoadBounds()
        {
            Rectangle wa = Screen.PrimaryScreen.WorkingArea;

            if (_opt.Bounds.HasValue)
            {
                Bounds = _opt.Bounds.Value;
                return;
            }

            string state = Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "redspiderbox.state");
            try
            {
                if (File.Exists(state))
                {
                    string[] p = File.ReadAllText(state).Split(',');
                    if (p.Length >= 4)
                    {
                        Rectangle r = new Rectangle(int.Parse(p[0]), int.Parse(p[1]), int.Parse(p[2]), int.Parse(p[3]));
                        if (r.Width >= 480 && r.Height >= 300 && Screen.AllScreens.Length > 0)
                        {
                            bool visible = false;
                            foreach (Screen s in Screen.AllScreens)
                                if (s.WorkingArea.IntersectsWith(r)) visible = true;
                            if (visible)
                            {
                                if (p.Length >= 5 && !_opt.TopmostSpecified) TopMost = p[4].Trim() == "1";
                                Bounds = r;
                                return;
                            }
                        }
                    }
                }
            }
            catch { }

            int w = (int)(wa.Width * 0.62);
            int h = w * 9 / 16;
            if (h > wa.Height * 0.86) { h = (int)(wa.Height * 0.86); w = h * 16 / 9; }
            Bounds = new Rectangle(wa.Right - w - 24, wa.Top + (wa.Height - h) / 2, w, h);
        }

        void SaveBounds()
        {
            try
            {
                string state = Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "redspiderbox.state");
                Rectangle r = WindowState == FormWindowState.Normal ? Bounds : RestoreBounds;
                File.WriteAllText(state, string.Format(CultureInfo.InvariantCulture, "{0},{1},{2},{3},{4}",
                    r.X, r.Y, r.Width, r.Height, TopMost ? 1 : 0));
            }
            catch { }
        }

        protected override void OnHandleCreated(EventArgs e)
        {
            base.OnHandleCreated(e);
            Log.Init(AppDomain.CurrentDomain.BaseDirectory);

            bool ok1 = Win32.RegisterHotKey(Handle, HotkeyToggle, Win32.MOD_CONTROL | Win32.MOD_ALT | Win32.MOD_SHIFT | Win32.MOD_NOREPEAT, (uint)Keys.R);
            bool ok2 = Win32.RegisterHotKey(Handle, HotkeyTopmost, Win32.MOD_CONTROL | Win32.MOD_ALT | Win32.MOD_SHIFT | Win32.MOD_NOREPEAT, (uint)Keys.T);
            bool ok3 = Win32.RegisterHotKey(Handle, HotkeyQuit, Win32.MOD_CONTROL | Win32.MOD_ALT | Win32.MOD_SHIFT | Win32.MOD_NOREPEAT, (uint)Keys.X);
            Log.W(string.Format("启动 pid={0} 目标=[{1}] dir=[{2}] clamp={3} 热键 R/T/X={4}/{5}/{6}",
                _ownPid, string.Join(",", _opt.Names.ToArray()), _opt.Dir, _opt.ClampMode, ok1, ok2, ok3));

            _timer.Start();
        }

        protected override void WndProc(ref Message m)
        {
            if (m.Msg == Win32.WM_HOTKEY)
            {
                int id = m.WParam.ToInt32();
                if (id == HotkeyToggle) { ToggleEnabled(); return; }
                if (id == HotkeyTopmost) { ToggleTopmost(); return; }
                if (id == HotkeyQuit) { Close(); return; }
            }
            base.WndProc(ref m);
        }

        protected override void OnResize(EventArgs e)
        {
            base.OnResize(e);
            if (_wrapped.Count == 0) return;
            foreach (KeyValuePair<IntPtr, WrappedInfo> kv in new List<KeyValuePair<IntPtr, WrappedInfo>>(_wrapped))
                if (!Reassert(kv.Key, kv.Value)) _wrapped.Remove(kv.Key);
        }

        protected override void OnFormClosing(FormClosingEventArgs e)
        {
            _timer.Stop();
            foreach (KeyValuePair<IntPtr, WrappedInfo> kv in new List<KeyValuePair<IntPtr, WrappedInfo>>(_wrapped))
                Detach(kv.Key);
            try { Win32.UnregisterHotKey(Handle, HotkeyToggle); } catch { }
            try { Win32.UnregisterHotKey(Handle, HotkeyTopmost); } catch { }
            try { Win32.UnregisterHotKey(Handle, HotkeyQuit); } catch { }
            SaveBounds();
            Log.W("退出");
            base.OnFormClosing(e);
        }

        void ToggleEnabled()
        {
            _enabled = !_enabled;
            if (!_enabled)
            {
                foreach (KeyValuePair<IntPtr, WrappedInfo> kv in new List<KeyValuePair<IntPtr, WrappedInfo>>(_wrapped))
                    Detach(kv.Key);
                _wrapped.Clear();
                Log.W("暂停：全部放行");
            }
            else
            {
                Log.W("恢复包窗口");
            }
            RefreshUi(true);
        }

        void ToggleTopmost()
        {
            TopMost = !TopMost;
            Log.W("置顶=" + TopMost);
        }

        void SafeTick()
        {
            try { Tick(); }
            catch (Exception ex)
            {
                Log.W("tick 异常: " + ex.Message);
            }
        }

        void Tick()
        {
            if ((DateTime.UtcNow - _lastScan).TotalMilliseconds > 1000)
            {
                _pidHit.Clear();
                _lastScan = DateTime.UtcNow;
            }

            if (_enabled)
            {
                foreach (IntPtr h in ScanFullscreenTargets())
                {
                    if (_wrapped.ContainsKey(h)) continue;
                    Attach(h);
                }
            }

            List<IntPtr> dead = null;
            foreach (KeyValuePair<IntPtr, WrappedInfo> kv in _wrapped)
            {
                if (_enabled && Reassert(kv.Key, kv.Value)) continue;
                if (!Win32.IsWindow(kv.Key))
                {
                    if (dead == null) dead = new List<IntPtr>();
                    dead.Add(kv.Key);
                }
            }

            if (dead != null)
            {
                foreach (IntPtr h in dead) _wrapped.Remove(h);
                Log.W("目标窗口已关闭，共 " + _wrapped.Count);
            }

            RefreshUi(false);
        }

        List<IntPtr> ScanFullscreenTargets()
        {
            List<IntPtr> found = new List<IntPtr>();
            Win32.EnumWindows(delegate(IntPtr h, IntPtr l)
            {
                uint pid;
                Win32.GetWindowThreadProcessId(h, out pid);
                if (pid == 0 || pid == _ownPid) return true;
                if (!IsTargetPid(pid)) return true;
                if (!LooksLikeFullscreen(h)) return true;
                found.Add(h);
                return true;
            }, IntPtr.Zero);
            return found;
        }

        bool IsTargetPid(uint pid)
        {
            bool hit;
            if (_pidHit.TryGetValue(pid, out hit)) return hit;

            hit = false;
            try
            {
                using (Process p = Process.GetProcessById((int)pid))
                {
                    string name = p.ProcessName;
                    foreach (string raw in _opt.Names)
                    {
                        string n = raw.EndsWith(".exe", StringComparison.OrdinalIgnoreCase) ? raw.Substring(0, raw.Length - 4) : raw;
                        if (string.Equals(name, n, StringComparison.OrdinalIgnoreCase)) { hit = true; break; }
                    }
                    if (!hit && _opt.Dir.Length > 0)
                    {
                        try
                        {
                            string path = p.MainModule.FileName;
                            hit = path.StartsWith(_opt.Dir, StringComparison.OrdinalIgnoreCase);
                        }
                        catch { }
                    }
                }
            }
            catch { }

            _pidHit[pid] = hit;
            return hit;
        }

        bool LooksLikeFullscreen(IntPtr h)
        {
            if (!Win32.IsWindowVisible(h)) return false;
            if (Win32.GetAncestor(h, Win32.GA_ROOT) != h) return false;

            Win32.RECT r;
            if (!Win32.GetWindowRect(h, out r)) return false;
            if (r.Width < 320 || r.Height < 240) return false;

            int style = Win32.GetWindowLong(h, Win32.GWL_STYLE);
            bool borderless = ((style & Win32.WS_CAPTION) == 0) || ((style & Win32.WS_POPUP) != 0);
            if (!borderless) return false;

            IntPtr mon = Win32.MonitorFromWindow(h, Win32.MONITOR_DEFAULTTONEAREST);
            Win32.MONITORINFO mi = new Win32.MONITORINFO();
            mi.cbSize = Marshal.SizeOf(typeof(Win32.MONITORINFO));
            if (!Win32.GetMonitorInfo(mon, ref mi)) return false;

            return r.Width >= mi.rcMonitor.Width * 0.85 && r.Height >= mi.rcMonitor.Height * 0.85;
        }

        void Attach(IntPtr h)
        {
            WrappedInfo info = new WrappedInfo();
            info.Hwnd = h;
            info.Style = Win32.GetWindowLong(h, Win32.GWL_STYLE);
            info.ExStyle = Win32.GetWindowLong(h, Win32.GWL_EXSTYLE);
            Win32.GetWindowRect(h, out info.Rect);
            info.Owner = Win32.GetParent(h);

            if (_opt.ClampMode)
            {
                info.Clamped = true;
                info.ClampRect = SuggestClampRect();
            }

            _wrapped[h] = info;
            Log.W(string.Format("捕获 hwnd=0x{0:X} class={1} {2}x{3} style=0x{4:X8} ex=0x{5:X8} clamp={6}",
                h.ToInt64(), ClassOf(h), info.Rect.Width, info.Rect.Height, info.Style, info.ExStyle, info.Clamped));

            Reassert(h, info);
            RefreshUi(true);
        }

        bool Reassert(IntPtr h, WrappedInfo info)
        {
            if (!Win32.IsWindow(h)) return false;

            if (info.Clamped) return ReassertClamp(h, info);
            return ReassertWrap(h, info);
        }

        bool ReassertWrap(IntPtr h, WrappedInfo info)
        {
            int style = Win32.GetWindowLong(h, Win32.GWL_STYLE);
            int ex = Win32.GetWindowLong(h, Win32.GWL_EXSTYLE);

            // 注意：这里不能强行加 WS_VISIBLE——目标程序自己隐藏窗口时要让它保持隐藏
            int wantStyle = (style | Win32.WS_CHILD | Win32.WS_CLIPSIBLINGS)
                & ~(Win32.WS_POPUP | Win32.WS_CAPTION | Win32.WS_THICKFRAME | Win32.WS_SYSMENU
                    | Win32.WS_MINIMIZEBOX | Win32.WS_MAXIMIZEBOX | Win32.WS_DISABLED);
            int wantEx = ex & ~(Win32.WS_EX_TOPMOST | Win32.WS_EX_APPWINDOW | Win32.WS_EX_WINDOWEDGE
                    | Win32.WS_EX_DLGMODALFRAME | Win32.WS_EX_MDICHILD);

            if (wantStyle != style) Win32.SetWindowLong(h, Win32.GWL_STYLE, wantStyle);
            if (wantEx != ex) Win32.SetWindowLong(h, Win32.GWL_EXSTYLE, wantEx);
            if (Win32.GetParent(h) != Handle) Win32.SetParent(h, Handle);

            int cw = ClientSize.Width, ch = ClientSize.Height;
            if (cw < 10 || ch < 10) { cw = Math.Max(cw, 10); ch = Math.Max(ch, 10); }

            Win32.RECT cur;
            Win32.GetWindowRect(h, out cur);
            Rectangle host = GetClientScreenRect();
            if (!NearlySame(cur, host))
            {
                Win32.MoveWindow(h, 0, 0, cw, ch, true);
                Win32.SetWindowPos(h, Win32.HWND_TOP, 0, 0, cw, ch, Win32.SWP_NOACTIVATE | Win32.SWP_FRAMECHANGED);
                Win32.RedrawWindow(h, IntPtr.Zero, IntPtr.Zero, Win32.RDW_INVALIDATE | Win32.RDW_UPDATENOW | Win32.RDW_ALLCHILDREN);
            }

            Win32.ClipCursor(IntPtr.Zero);
            return true;
        }

        bool ReassertClamp(IntPtr h, WrappedInfo info)
        {
            int cur = Win32.GetWindowLong(h, Win32.GWL_STYLE);
            int want = (info.Style | Win32.WS_CAPTION | Win32.WS_THICKFRAME | Win32.WS_SYSMENU
                        | Win32.WS_MINIMIZEBOX | Win32.WS_MAXIMIZEBOX | Win32.WS_CLIPSIBLINGS)
                       & ~Win32.WS_POPUP;
            int ex = Win32.GetWindowLong(h, Win32.GWL_EXSTYLE);
            int wantEx = ex & ~(Win32.WS_EX_TOPMOST | Win32.WS_EX_APPWINDOW | Win32.WS_EX_WINDOWEDGE);

            if (want != cur) Win32.SetWindowLong(h, Win32.GWL_STYLE, want);
            if (wantEx != ex) Win32.SetWindowLong(h, Win32.GWL_EXSTYLE, wantEx);

            // 只在它又铺满屏幕时才摆回去，用户自己拖走就别管
            if (LooksLikeFullscreen(h))
            {
                Win32.SetWindowPos(h, Win32.HWND_NOTOPMOST, info.ClampRect.Left, info.ClampRect.Top,
                    info.ClampRect.Width, info.ClampRect.Height,
                    Win32.SWP_NOACTIVATE | Win32.SWP_FRAMECHANGED | Win32.SWP_SHOWWINDOW);
                Win32.ClipCursor(IntPtr.Zero);
            }
            return true;
        }

        Rectangle SuggestClampRect()
        {
            Rectangle wa = Screen.PrimaryScreen.WorkingArea;
            int w = (int)(wa.Width * 0.6), h = w * 9 / 16;
            if (h > wa.Height * 0.8) { h = (int)(wa.Height * 0.8); w = h * 16 / 9; }
            return new Rectangle(wa.Left + 40, wa.Top + 40, w, h);
        }

        Rectangle GetClientScreenRect()
        {
            Point tl = PointToScreen(Point.Empty);
            return new Rectangle(tl.X, tl.Y, ClientSize.Width, ClientSize.Height);
        }

        static bool NearlySame(Win32.RECT r, Rectangle t)
        {
            return Math.Abs(r.Left - t.Left) <= 2 && Math.Abs(r.Top - t.Top) <= 2
                && Math.Abs(r.Width - t.Width) <= 2 && Math.Abs(r.Height - t.Height) <= 2;
        }

        void Detach(IntPtr h)
        {
            WrappedInfo info;
            if (!_wrapped.TryGetValue(h, out info)) return;
            _wrapped.Remove(h);
            if (!Win32.IsWindow(h)) return;

            try
            {
                if (info.Clamped)
                {
                    Win32.SetWindowLong(h, Win32.GWL_STYLE, info.Style);
                    Win32.SetWindowLong(h, Win32.GWL_EXSTYLE, info.ExStyle);
                    Win32.SetWindowPos(h, Win32.HWND_NOTOPMOST, info.Rect.Left, info.Rect.Top, info.Rect.Width, info.Rect.Height,
                        Win32.SWP_NOACTIVATE | Win32.SWP_FRAMECHANGED | Win32.SWP_SHOWWINDOW);
                }
                else
                {
                    Win32.SetParent(h, info.Owner == Handle ? IntPtr.Zero : info.Owner);
                    Win32.SetWindowLong(h, Win32.GWL_STYLE, info.Style);
                    Win32.SetWindowLong(h, Win32.GWL_EXSTYLE, info.ExStyle);
                    Win32.SetWindowPos(h, Win32.HWND_NOTOPMOST, info.Rect.Left, info.Rect.Top, info.Rect.Width, info.Rect.Height,
                        Win32.SWP_NOACTIVATE | Win32.SWP_FRAMECHANGED | Win32.SWP_SHOWWINDOW);
                }
                Log.W("还原 hwnd=0x" + h.ToString("X"));
            }
            catch (Exception ex)
            {
                Log.W("还原失败: " + ex.Message);
            }
        }

        void RefreshUi(bool force)
        {
            int n = _wrapped.Count;
            int shown = 0;
            foreach (KeyValuePair<IntPtr, WrappedInfo> kv in _wrapped)
                if (Win32.IsWindow(kv.Key) && Win32.IsWindowVisible(kv.Key)) shown++;

            string sig = n + "|" + shown + "|" + _enabled;
            if (!force && sig == _lastSig) return;
            _lastSig = sig;

            _hint.Visible = shown == 0;
            string state = !_enabled ? "已暂停（放行全屏）"
                         : (n == 0 ? "待命中" : (shown == 0 ? "已捕获 " + n + " 个（画面已隐藏）" : "已包住 " + n + " 个窗口"));
            Text = "红蜘蛛窗口盒 · " + state;

            if (shown == 0)
            {
                string targets = string.Join(" / ", _opt.Names.ToArray());
                _hint.Text = (_opt.ClampMode ? "模式：只加边框（不塞进本窗口）\r\n" : "")
                           + "监视：" + targets + (_opt.Dir.Length > 0 ? "\r\n目录：" + _opt.Dir : "") + "\r\n\r\n"
                           + (!_enabled
                                ? "已暂停：全屏会正常铺满。Ctrl+Alt+Shift+R 恢复。"
                                : (n > 0
                                    ? "窗口已捕获但当前隐藏，它再显示时会直接回到框里。"
                                    : "红蜘蛛一旦弹出全屏，就会被塞进这个框里。\r\n把它拖到角落、拉成你要的大小即可。"))
                           + "\r\n\r\nCtrl+Alt+Shift+R 暂停/恢复    Ctrl+Alt+Shift+T 置顶    Ctrl+Alt+Shift+X 退出";
            }
        }

        static string ClassOf(IntPtr h)
        {
            StringBuilder sb = new StringBuilder(256);
            Win32.GetClassName(h, sb, sb.Capacity);
            return sb.ToString();
        }
    }

    internal static class Program
    {
        [STAThread]
        static void Main(string[] args)
        {
            Win32.MakeDpiAware();
            Application.EnableVisualStyles();
            Application.SetCompatibleTextRenderingDefault(false);

            bool created;
            using (Mutex mutex = new Mutex(true, "RedSpiderBox.SingleInstance", out created))
            {
                if (!created)
                {
                    MessageBox.Show("红蜘蛛窗口盒已经在运行了。", "RedSpiderBox", MessageBoxButtons.OK, MessageBoxIcon.Information);
                    return;
                }

                Options opt = Options.Parse(args);
                using (BoxForm form = new BoxForm(opt))
                {
                    if (opt.ClampMode)
                    {
                        // clamp 模式不需要宿主窗口：藏到屏幕外，只保留消息循环与热键
                        form.ShowInTaskbar = false;
                        form.FormBorderStyle = FormBorderStyle.None;
                        form.Opacity = 0;
                        form.MinimumSize = Size.Empty;
                        form.Size = new Size(1, 1);
                        form.Location = new Point(-32000, -32000);
                    }
                    else if (opt.StartMinimized)
                    {
                        form.WindowState = FormWindowState.Minimized;
                    }
                    Application.Run(form);
                }
            }
        }
    }
}
