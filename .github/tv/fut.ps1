cd .github/tv
ffmpeg -v error -y -f lavfi -i "mandelbrot=s=1920x1080:r=60:end_scale=0.05:end_pts=1800" -f lavfi -i "sine=440:r=48000" -t 24 -vf "noise=alls=6:allf=t,format=yuv420p" -c:v libx264 -preset ultrafast -profile:v high -b:v 7M -maxrate 8M -bufsize 8M -g 120 -keyint_min 120 -sc_threshold 0 -bf 2 -c:a aac -b:a 160k -f hls -hls_time 2 -hls_segment_type fmp4 -hls_playlist_type vod -hls_fmp4_init_filename init.mp4 -hls_segment_filename 's%03d.m4s' a.m3u8
Get-ChildItem *.m4s | Measure-Object -Sum Length | % { "darabok $($_.Count) $($_.Sum)" }
$n = Start-Process node srv.js -PassThru -NoNewWindow -RedirectStandardOutput ki.txt
Start-Sleep 1
foreach ($m in 'live=0','live=1') {
  "=== $m"
  $p = Start-Process ..\..\target\fast\fastshark.exe -ArgumentList '--profile',"$PWD\pp",'--exit-after','34',"http://localhost:8860/?$m" -PassThru -RedirectStandardError hiba.txt
  Start-Sleep 10
  $a = @{}; Get-Process fastshark | % { $a[$_.Id] = $_.TotalProcessorTime.TotalMilliseconds }
  Start-Sleep 10
  Get-Process fastshark | % { "[--] CPU $($_.Id) $([int](($_.TotalProcessorTime.TotalMilliseconds - $a[$_.Id])/100))%  $([int]($_.WorkingSet64/1MB)) MB $($_.PriorityClass)" }
  Add-Type -AssemblyName System.Windows.Forms,System.Drawing
  $b = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds; "[--] kepernyo $b"
  $g = New-Object System.Drawing.Bitmap $b.Width,$b.Height; [System.Drawing.Graphics]::FromImage($g).CopyFromScreen(0,0,0,0,$g.Size); $g.Save("$PWD\kep-$($m[-1]).png")
  $p.WaitForExit(30000) | Out-Null
  Get-Process fastshark -ErrorAction SilentlyContinue | Stop-Process
  Get-Content hiba.txt | select -First 40 | % { "[--] $_" }
}
Stop-Process $n
Get-Content ki.txt | % { "[--] $_" }
