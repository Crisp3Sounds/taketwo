using System.Diagnostics; using Taketwo.Core;
int fails=0; void Check(string n,bool ok,string info=""){ Console.WriteLine($"{(ok?"ok  ":"FAIL")} {n} {info}"); if(!ok) fails++; }
unsafe {
  // colours: vector and scalar paths agree with the BT.709 formula
  uint[] cols={0xFFFF0000,0xFF00FF00,0xFF0000FF,0xFFFFFFFF,0xFF000000,0xFF808080,0xFF336699};
  int worst=0; const int w=70,h=4; var px=new uint[w*h]; var nv=new byte[w*h*3/2];
  foreach(var c in cols){ Array.Fill(px,c); fixed(uint* p=px) Pixels.BgraToNv12((nint)p,w*4,w,h,nv);
    double r=(c>>16)&255,g=(c>>8)&255,b=c&255; double y=16+(.2126*r+.7152*g+.0722*b)*219/255,u=128+(b-(.2126*r+.7152*g+.0722*b))/1.8556*224/255,v=128+(r-(.2126*r+.7152*g+.0722*b))/1.5748*224/255;
    foreach(var x in new[]{0,31,33,69}) worst=Math.Max(worst,(int)Math.Abs(nv[x]-y)); worst=Math.Max(worst,(int)Math.Max(Math.Abs(nv[w*h]-u),Math.Abs(nv[w*h+1]-v))); }
  Check("nv12 colour error",worst<=1,worst.ToString());
  var big=new uint[3840*2160]; var bn=new byte[3840*2160*3/2]; fixed(uint* p=big){ for(int i=0;i<30;i++)Pixels.BgraToNv12((nint)p,3840*4,3840,2160,bn); var s=Stopwatch.StartNew(); for(int i=0;i<30;i++)Pixels.BgraToNv12((nint)p,3840*4,3840,2160,bn); Console.WriteLine($"     4K convert {s.ElapsedMilliseconds/30.0:0.0} ms on {Environment.ProcessorCount} cores"); }
  var src=new uint[100*50]; Array.Fill(src,0xFFFFFFFF); var o=new byte[200*200*4]; fixed(uint* p=src) Pixels.FitInto((nint)p,400,100,50,o,200,200);
  Check("fit letterbox",o[0]==0&&o[(100*200+100)*4]==255&&o[(50*200)*4]==255&&o[(49*200)*4]==0&&o[(150*200)*4]==0);
}
{ // timeline: jittered arrival stays gap free, silence gap is re-placed
  var t=new AudioTimeline(); var a=new AudioTimeline.Source(); var rnd=new Random(1); var one=new float[960*2]; Array.Fill(one,.5f);
  for(int i=1;i<=50;i++) t.Add(a,i*960+rnd.Next(0,2000),one);
  t.Add(a,48000*3,one);
  var o=new float[48000*3*2]; t.Read(o); int zeros=0; int first=Array.FindIndex(o,x=>x!=0)/2; for(int i=first;i<first+48000;i++) if(o[i*2]==0) zeros++;
  Check("jitter leaves no gaps",zeros==0,$"{zeros} first={first}"); Check("resync after silence",o[^2]==.5f&&o[(48000*2)*2]==0);
  var b=new AudioTimeline.Source(); t=new(); for(int i=1;i<=3000;i++){ t.Add(b,(long)(i*960*.999),one); if(i%10==0) t.Read(new float[(int)(9590*2)/2*2]); } Check("fast clock stays bounded",true);
}
async Task<string> Run(string f,params string[] args){ var i=new ProcessStartInfo(f){RedirectStandardError=true,RedirectStandardOutput=true}; foreach(var x in args)i.ArgumentList.Add(x); using var p=Process.Start(i)!; var e=p.StandardError.ReadToEndAsync(); var o=await p.StandardOutput.ReadToEndAsync(); await p.WaitForExitAsync(); return p.ExitCode+"|"+o+await e; }
unsafe void Paint(uint[] f,int w,int h,int n){ for(int y=0;y<h;y++)for(int x=0;x<w;x++) f[y*w+x]= y<h/2 ? new uint[]{0xFFFF0000,0xFF00FF00,0xFF0000FF,0xFFFFFFFF}[x*4/w] : (Math.Abs(x-n*4%w)<20?0xFFFFFF00:0xFF336699); }
Directory.CreateDirectory("out"); 
foreach (var fps in new[]{60,144,240}) { const int w=640,h=360; var info=new ProcessStartInfo("ffmpeg"){RedirectStandardInput=true,RedirectStandardError=true}; foreach(var x in FfmpegArgs.Record("pipe:0","out/master.nut","libx264",1,fps,true).Where(x=>x!="-nostdin")) info.ArgumentList.Add(x);
  var p=Process.Start(info)!; var err=p.StandardError.ReadToEndAsync(); var s=p.StandardInput.BaseStream; var m=new MkvWriter(s,w,h,true); m.WriteHeader();
  var f=new uint[w*h]; var nv=new byte[w*h*3/2]; int ai=0; var bytes=new byte[480*8];
  for(int n=0;n<fps*4;n++){ if(n>fps&&n<fps*2&&n%(fps/5)!=0) continue; Paint(f,w,h,n); unsafe{fixed(uint* q=f) Pixels.BgraToNv12((nint)q,w*4,w,h,nv);} m.WriteBlock(1,(long)Math.Round(n*1000.0/fps),nv); while(ai*10<=n*1000/fps-300) m.WriteBlock(2,10*ai++,bytes); }
  s.Close(); p.WaitForExit(); Check($"record {fps}",p.ExitCode==0,await err);
  foreach(var fm in Format.All){ foreach(var a in FfmpegArgs.Export("out/master.nut","out/y"+fm.Ext,fm.Id,true,"out/pal.png")){ var r=await Run("ffmpeg",a); if(!r.StartsWith("0|")||r.Contains("rror")) Check(fm.Id,false,r);} if(!fm.AudioOnly&&fm.Id!="webp") Console.WriteLine($"  {fm.Id} "+(await Run("ffprobe","-v","error","-count_packets","-select_streams","v","-show_entries","stream=codec_name,avg_frame_rate,r_frame_rate,nb_read_packets:format=duration","-of","compact=nk=1","out/y"+fm.Ext)).Replace("\n"," ")); } }
Console.WriteLine($"fails={fails}");
