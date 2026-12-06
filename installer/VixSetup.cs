// VIX-PC Setup: everything a new player needs, in one window.
//   1. Visual Studio's C++ build tools, Rust and Git, if missing (winget, Windows' own installer)
//   2. VIX-PC's source from GitHub (cloned, or brought up to date)
//   3. the build (target\release\larp.exe)
//   4. the player's own game_scarlett_master.exe (picked once)
//   5. NVIDIA cards: the driver's shader memory raised for the game (Windows asks once)
//   6. a "VIX-PC" shortcut on the desktop, then the game starts
// Build: "Build installer.cmd" next to this file (the C# compiler that comes with Windows).
using System;
using System.Diagnostics;
using System.Drawing;
using System.IO;
using System.Management;
using System.Reflection;
using System.Threading;
using System.Windows.Forms;

[assembly: AssemblyTitle("VIX-PC Setup")]
[assembly: AssemblyProduct("VIX-PC")]
[assembly: AssemblyCompany("vixworksinc")]
[assembly: AssemblyDescription("Installs the build tools, downloads and builds VIX-PC, and starts it.")]
[assembly: AssemblyVersion("1.0.0.0")]
[assembly: AssemblyFileVersion("1.0.0.0")]

static class VixSetup
{
    const string Repo = "https://github.com/vixworksinc/VIX-PC.git";
    const string GameExe = "game_scarlett_master.exe";

    // Unattended (for testing): VIX-PC Setup.exe --dir <folder> --game <exe> [--no-launch]
    static string ArgDir, ArgGame;
    static bool NoLaunch;

    [STAThread]
    static void Main(string[] args)
    {
        for (int i = 0; i < args.Length; i++)
        {
            if (args[i] == "--dir" && i + 1 < args.Length) ArgDir = args[++i];
            else if (args[i] == "--game" && i + 1 < args.Length) ArgGame = args[++i];
            else if (args[i] == "--no-launch") NoLaunch = true;
        }
        Application.EnableVisualStyles();
        Application.Run(new SetupForm());
    }

    class SetupForm : Form
    {
        readonly TextBox folder = new TextBox();
        readonly TextBox game = new TextBox();
        readonly CheckBox frameGen = new CheckBox();
        readonly Label gpu = new Label();
        readonly Label step = new Label();
        readonly ProgressBar bar = new ProgressBar();
        readonly TextBox log = new TextBox();
        readonly Button install = new Button();
        string gpuName = "";
        bool nvidia;

        public SetupForm()
        {
            Text = "VIX-PC Setup";
            ClientSize = new Size(720, 560);
            FormBorderStyle = FormBorderStyle.FixedSingle;
            MaximizeBox = false;
            StartPosition = FormStartPosition.CenterScreen;
            Font = new Font("Segoe UI", 9.5f);
            try { Icon = Icon.ExtractAssociatedIcon(Application.ExecutablePath); } catch { }

            var title = new Label { Text = "VIX-PC Setup", Font = new Font("Segoe UI", 16f, FontStyle.Bold), Location = new Point(16, 12), AutoSize = true };
            var about = new Label
            {
                Text = "Installs what VIX-PC needs, downloads and builds it, and starts the game. The first time takes 20-60 minutes "
                     + "(about 8 GB of tools). Leave this window open; Windows may ask for permission a few times.",
                Location = new Point(18, 50), Size = new Size(684, 40)
            };
            Controls.Add(title);
            Controls.Add(about);

            Controls.Add(new Label { Text = "Your game (" + GameExe + "):", Location = new Point(18, 100), AutoSize = true });
            game.Location = new Point(18, 122); game.Width = 590;
            var pickGame = new Button { Text = "Browse...", Location = new Point(616, 120), Width = 86 };
            pickGame.Click += (s, e) => PickGame();
            Controls.Add(game); Controls.Add(pickGame);

            Controls.Add(new Label { Text = "Install VIX-PC in:", Location = new Point(18, 156), AutoSize = true });
            folder.Location = new Point(18, 178); folder.Width = 590;
            folder.Text = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), "VIX-PC");
            var pickFolder = new Button { Text = "Browse...", Location = new Point(616, 176), Width = 86 };
            pickFolder.Click += (s, e) =>
            {
                using (var d = new FolderBrowserDialog { Description = "Folder for VIX-PC (a new folder named VIX-PC is made in it)" })
                    if (d.ShowDialog(this) == DialogResult.OK) folder.Text = Path.Combine(d.SelectedPath, "VIX-PC");
            };
            Controls.Add(folder); Controls.Add(pickFolder);

            frameGen.Text = "Frame generation (about 60 fps on screen from the game's 30; F10 in game changes it)";
            frameGen.Checked = true; frameGen.Location = new Point(18, 214); frameGen.AutoSize = true;
            Controls.Add(frameGen);

            gpu.Location = new Point(18, 242); gpu.Size = new Size(684, 20);
            Controls.Add(gpu);

            install.Text = "Install and play"; install.Font = new Font("Segoe UI", 11f, FontStyle.Bold);
            install.Location = new Point(18, 270); install.Size = new Size(684, 40);
            install.Click += (s, e) => Start();
            Controls.Add(install);

            step.Location = new Point(18, 318); step.Size = new Size(684, 20); step.Text = "Ready.";
            bar.Location = new Point(18, 340); bar.Size = new Size(684, 14); bar.Maximum = 7;
            log.Location = new Point(18, 362); log.Size = new Size(684, 184);
            log.Multiline = true; log.ScrollBars = ScrollBars.Vertical; log.ReadOnly = true;
            log.Font = new Font("Consolas", 8.5f); log.BackColor = Color.Black; log.ForeColor = Color.Gainsboro;
            Controls.Add(step); Controls.Add(bar); Controls.Add(log);

            if (ArgDir != null) folder.Text = ArgDir;
            if (ArgGame != null) game.Text = ArgGame;
            if (ArgDir != null && ArgGame != null) Shown += (s, e) => Start();
            DetectGpu();
            string existing = Path.Combine(folder.Text, "game-path.txt");
            if (ArgGame == null && File.Exists(existing)) game.Text = File.ReadAllText(existing).Trim().Trim('"');
        }

        void DetectGpu()
        {
            try
            {
                using (var q = new ManagementObjectSearcher("SELECT Name, AdapterCompatibility FROM Win32_VideoController"))
                    foreach (ManagementObject o in q.Get())
                    {
                        string name = (o["Name"] ?? "").ToString();
                        string maker = (o["AdapterCompatibility"] ?? "").ToString();
                        if (name.IndexOf("Basic Display", StringComparison.OrdinalIgnoreCase) >= 0) continue;
                        bool nv = maker.IndexOf("NVIDIA", StringComparison.OrdinalIgnoreCase) >= 0;
                        bool amd = maker.IndexOf("AMD", StringComparison.OrdinalIgnoreCase) >= 0 || maker.IndexOf("Advanced Micro", StringComparison.OrdinalIgnoreCase) >= 0;
                        // A discrete card wins over a processor's graphics.
                        if (gpuName == "" || nv || (amd && !nvidia)) { gpuName = name; nvidia = nv; }
                    }
            }
            catch { }
            if (gpuName == "") gpu.Text = "Graphics card: not found (VIX-PC needs a DirectX 12 card with ray tracing).";
            else if (nvidia) gpu.Text = "Graphics card: " + gpuName + "  (DLSS upscaling, FSR frame generation)";
            else gpu.Text = "Graphics card: " + gpuName + "  (AMD FSR upscaling and frame generation)";
        }

        void PickGame()
        {
            using (var d = new OpenFileDialog { Title = "Your " + GameExe, Filter = GameExe + "|" + GameExe })
                if (d.ShowDialog(this) == DialogResult.OK) game.Text = d.FileName;
        }

        void Start()
        {
            if (!File.Exists(game.Text))
            {
                PickGame();
                if (!File.Exists(game.Text)) { MessageBox.Show(this, "Pick your " + GameExe + " first.", Text); return; }
            }
            string dir = folder.Text.Trim();
            string run = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "VIX-PC", "run");
            if (dir.Length < 4 || dir.StartsWith(run, StringComparison.OrdinalIgnoreCase))
            {
                MessageBox.Show(this, "Pick another folder for VIX-PC.", Text);
                return;
            }
            install.Enabled = false;
            string gamePath = game.Text, fg = frameGen.Checked ? "1" : "0";
            var t = new Thread(() =>
            {
                bool ok = false;
                try { ok = Run(dir, gamePath, fg); }
                catch (Exception e) { Log("Error: " + e.Message); }
                Invoke((Action)(() =>
                {
                    if (ok) { Step("Done. The game is starting; next time use the VIX-PC icon on your desktop."); bar.Value = bar.Maximum; }
                    else
                    {
                        install.Enabled = true;
                        install.Text = "Try again";
                        MessageBox.Show(this, "Setup stopped: " + step.Text + "\n\nThe last lines of the log say why. Fix that and press Try again; finished steps are skipped.", Text, MessageBoxButtons.OK, MessageBoxIcon.Warning);
                    }
                }));
            }) { IsBackground = true };
            t.Start();
        }

        // ---- the steps ----

        bool Run(string dir, string gamePath, string fg)
        {
            string user = Environment.GetFolderPath(Environment.SpecialFolder.UserProfile);
            string cargoBin = Path.Combine(user, ".cargo", "bin");
            AddPath(cargoBin);
            AddPath(@"C:\Program Files\Git\cmd");

            // 1. Tools.
            Step("1/6  Checking the build tools...");
            string vswhere = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFilesX86), @"Microsoft Visual Studio\Installer\vswhere.exe");
            bool haveVs = File.Exists(vswhere) && Output(vswhere, "-products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath").Trim() != "";
            bool haveRust = File.Exists(Path.Combine(cargoBin, "cargo.exe")) || Found("cargo");
            bool haveGit = Found("git");
            if (!haveVs || !haveRust || !haveGit)
            {
                if (!Found("winget"))
                {
                    Log("winget (App Installer) is missing. Install \"App Installer\" from the Microsoft Store, then press Try again.");
                    return false;
                }
                if (!haveVs)
                {
                    Step("1/6  Installing Visual Studio's C++ build tools (the largest part, 10-30 minutes)...");
                    Exec("winget", "install -e --id Microsoft.VisualStudio.2022.BuildTools --accept-package-agreements --accept-source-agreements --disable-interactivity "
                        + "--override \"--passive --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended\"", null);
                    if (!(File.Exists(vswhere) && Output(vswhere, "-products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath").Trim() != ""))
                    {
                        Log("The C++ build tools did not install (see above). Windows may have asked for permission and been refused.");
                        return false;
                    }
                }
                if (!haveRust)
                {
                    Step("1/6  Installing Rust...");
                    Exec("winget", "install -e --id Rustlang.Rustup --accept-package-agreements --accept-source-agreements --disable-interactivity", null);
                    if (!File.Exists(Path.Combine(cargoBin, "cargo.exe"))) { Log("Rust did not install (see above)."); return false; }
                }
                if (!haveGit)
                {
                    Step("1/6  Installing Git...");
                    Exec("winget", "install -e --id Git.Git --accept-package-agreements --accept-source-agreements --disable-interactivity", null);
                    if (!Found("git")) { Log("Git did not install (see above)."); return false; }
                }
            }
            Bar(1);

            // 2. Source.
            if (Directory.Exists(Path.Combine(dir, ".git")))
            {
                Step("2/6  Bringing VIX-PC up to date...");
                if (Exec("git", "pull --ff-only", dir) != 0) Log("(Could not update; building the copy that is there.)");
            }
            else
            {
                if (Directory.Exists(dir) && Directory.GetFileSystemEntries(dir).Length > 0)
                {
                    Log(dir + " is not empty and is not VIX-PC. Pick another folder.");
                    return false;
                }
                Step("2/6  Downloading VIX-PC...");
                if (Exec("git", "clone --depth 1 " + Repo + " \"" + dir + "\"", null) != 0) { Log("The download failed (see above)."); return false; }
            }
            Bar(2);

            // 3. Build: the Rust version the source names first (rust-toolchain.toml), then VIX-PC.
            Step("3/6  Building VIX-PC (5-15 minutes the first time)...");
            Exec(Path.Combine(cargoBin, "rustup.exe"), "toolchain install", dir);
            if (Exec(Path.Combine(cargoBin, "cargo.exe"), "build --locked --release -p larp", dir) != 0) { Log("The build failed: the first error above says why."); return false; }
            string larp = Path.Combine(dir, @"target\release\larp.exe");
            if (!File.Exists(larp)) { Log("The build made no larp.exe."); return false; }
            Bar(3);

            // 4. The game and the answers Start VIX-PC.cmd reads.
            Step("4/6  Saving your settings...");
            File.WriteAllText(Path.Combine(dir, "game-path.txt"), gamePath + "\r\n");
            File.WriteAllText(Path.Combine(dir, "vix-setup.txt"), "framegen=" + fg + "\r\n");
            Bar(4);

            // 5. NVIDIA's shader memory.
            if (nvidia)
            {
                string now = Output(larp, "nv-profile");
                if (now.Contains("2048 MiB") || now.Contains("1024 MiB")) Log("NVIDIA shader memory: already raised.");
                else
                {
                    Step("5/6  Raising NVIDIA's shader memory for the game (Windows asks for permission)...");
                    int mb = VramGb() >= 10 ? 2048 : 1024;
                    try
                    {
                        var p = Process.Start(new ProcessStartInfo(larp, "nv-profile --mb " + mb + " --exe " + GameExe) { UseShellExecute = true, Verb = "runas" });
                        p.WaitForExit();
                    }
                    catch (Exception e) { Log("Skipped (" + e.Message + "). If the game crashes with \"device removed\", run this setup again."); }
                }
            }
            else Log("Not an NVIDIA card: no driver change needed.");
            Bar(5);

            // 6. Shortcut, then the game.
            Step("6/6  Making the desktop shortcut and starting the game...");
            string start = Path.Combine(dir, "Start VIX-PC.cmd");
            try
            {
                string lnk = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.DesktopDirectory), "VIX-PC.lnk");
                Type shellType = Type.GetTypeFromProgID("WScript.Shell");
                dynamic shell = Activator.CreateInstance(shellType);
                dynamic s = shell.CreateShortcut(lnk);
                s.TargetPath = start;
                s.WorkingDirectory = dir;
                s.IconLocation = larp + ",0";
                s.Description = "Start VIX-PC";
                s.Save();
                Log("Shortcut: " + lnk);
            }
            catch (Exception e) { Log("No shortcut (" + e.Message + "); start the game with " + start); }
            if (NoLaunch) Log("(--no-launch: the game is not started)");
            else Process.Start(new ProcessStartInfo(start) { UseShellExecute = true, WorkingDirectory = dir });
            Bar(6);
            return true;
        }

        // ---- helpers ----

        static int VramGb()
        {
            long most = 0;
            try
            {
                using (var k = Microsoft.Win32.Registry.LocalMachine.OpenSubKey(@"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}"))
                    foreach (string sub in k.GetSubKeyNames())
                        using (var a = k.OpenSubKey(sub))
                        {
                            object v = a == null ? null : a.GetValue("HardwareInformation.qwMemorySize");
                            if (v is long && (long)v > most) most = (long)v;
                        }
            }
            catch { }
            return (int)(most >> 30);
        }

        static void AddPath(string p)
        {
            string path = Environment.GetEnvironmentVariable("PATH") ?? "";
            if (path.IndexOf(p, StringComparison.OrdinalIgnoreCase) < 0) Environment.SetEnvironmentVariable("PATH", p + ";" + path);
        }

        static bool Found(string exe)
        {
            foreach (string d in (Environment.GetEnvironmentVariable("PATH") ?? "").Split(';'))
            {
                try { if (d.Length > 0 && File.Exists(Path.Combine(d.Trim(), exe + ".exe"))) return true; } catch { }
            }
            return false;
        }

        static string Output(string exe, string args)
        {
            try
            {
                var p = Process.Start(new ProcessStartInfo(exe, args) { UseShellExecute = false, CreateNoWindow = true, RedirectStandardOutput = true, RedirectStandardError = true });
                string o = p.StandardOutput.ReadToEnd();
                p.WaitForExit();
                return o;
            }
            catch { return ""; }
        }

        int Exec(string exe, string args, string cwd)
        {
            Log("> " + Path.GetFileName(exe) + " " + args);
            var info = new ProcessStartInfo(exe, args)
            {
                UseShellExecute = false, CreateNoWindow = true,
                RedirectStandardOutput = true, RedirectStandardError = true,
            };
            if (cwd != null) info.WorkingDirectory = cwd;
            try
            {
                using (var p = new Process { StartInfo = info })
                {
                    p.OutputDataReceived += (s, e) => { if (e.Data != null) Log(e.Data); };
                    p.ErrorDataReceived += (s, e) => { if (e.Data != null) Log(e.Data); };
                    p.Start();
                    p.BeginOutputReadLine();
                    p.BeginErrorReadLine();
                    p.WaitForExit();
                    return p.ExitCode;
                }
            }
            catch (Exception e) { Log(e.Message); return -1; }
        }

        // Also kept in %LOCALAPPDATA%\VIX-PC\setup.log, to send to whoever helps.
        static readonly string LogFile = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "VIX-PC", "setup.log");
        static readonly object LogLock = new object();

        void Log(string line)
        {
            lock (LogLock)
            {
                try { Directory.CreateDirectory(Path.GetDirectoryName(LogFile)); File.AppendAllText(LogFile, line + Environment.NewLine); } catch { }
            }
            if (IsDisposed) return;
            BeginInvoke((Action)(() =>
            {
                if (log.TextLength > 200000) log.Text = log.Text.Substring(100000);
                log.AppendText(line + "\r\n");
            }));
        }

        void Step(string text)
        {
            Log("== " + text);
            BeginInvoke((Action)(() => step.Text = text));
        }

        void Bar(int v) { BeginInvoke((Action)(() => bar.Value = v)); }
    }
}
