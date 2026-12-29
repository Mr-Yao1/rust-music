package music.rust.beta;
import android.app.*;
import android.content.*;
import android.database.Cursor;
import android.graphics.*;
import android.graphics.drawable.*;
import android.media.MediaMetadataRetriever;
import android.net.Uri;
import android.os.*;
import android.provider.OpenableColumns;
import android.text.*;
import android.view.*;
import android.view.inputmethod.*;
import android.widget.*;
import org.json.*;
import java.util.*;
import static music.rust.beta.Core.*;

public class MainActivity extends Activity {
 final PeerPanel devices=new PeerPanel(this);
 JSONObject state,pending;
 LinearLayout root,body;
 ScrollView scroll;
 TextView title,artist,elapsed,lyric,heart;
 ImageView cover,toggle;
 SeekBar seek;
 Handler h=new Handler(Looper.getMainLooper());
 int ink,dim,paper,blue,tint,tab,revision,lastLine;
 boolean dark,full,drag,busy,openCatalog,hasResults;
 String key="",name="",query="",status="";
 static final String[] MODES={"列表循环","单曲循环","随机播放"};
 static final String[] EQ={"关闭","低音增强","人声","摇滚","流行","古典","电子"};
 int dp(int v){return Math.round(v*getResources().getDisplayMetrics().density);}
 void toast(String s){Toast.makeText(this,s,Toast.LENGTH_SHORT).show();}
 void bg(View v,int color,int radius){
  GradientDrawable d=new GradientDrawable();d.setColor(color);d.setCornerRadius(dp(radius));v.setBackground(d);
 }
 void put(LinearLayout p,View v,int w,int ht,float weight){
  p.addView(v,new LinearLayout.LayoutParams(w<0?w:dp(w),ht<0?ht:dp(ht),weight));
 }
 LinearLayout box(boolean vertical){
  LinearLayout l=new LinearLayout(this);l.setOrientation(vertical?1:0);l.setGravity(Gravity.CENTER_VERTICAL);return l;
 }
 void gap(int height){put(body,new View(this),-1,height,0);}
 LinearLayout row(){
  LinearLayout l=box(false);bg(l,paper,18);l.setPadding(dp(14),dp(6),dp(10),dp(6));l.setMinimumHeight(dp(59));put(body,l,-1,-2,0);gap(6);return l;
 }
 TextView label(String t,int size,int color,boolean bold){
  TextView v=new TextView(this);v.setText(t);v.setTextColor(color);v.setTextSize(size);
  if(bold)v.setTypeface(Typeface.DEFAULT_BOLD);v.setGravity(Gravity.CENTER_VERTICAL);
  v.setSingleLine();v.setEllipsize(TextUtils.TruncateAt.END);return v;
 }
 TextView button(String t,boolean active,Runnable run){
  TextView v=label(t,14,active?Color.WHITE:blue,true);v.setGravity(17);
  bg(v,active?(dark?0xff4963ae:blue):tint,14);v.setOnClickListener(x->run.run());return v;
 }
 ImageView icon(int id,String desc,Runnable fn){
  ImageView v=new ImageView(this);v.setImageResource(id);v.setContentDescription(desc);
  v.setColorFilter(ink);v.setPadding(dp(10),dp(10),dp(10),dp(10));v.setOnClickListener(x->fn.run());return v;
 }
 void head(String text){gap(14);put(body,label(" "+text,14,dim,true),-1,34,0);}
 LinearLayout pair(String a,String b){
  LinearLayout v=box(true);put(v,label(a,16,ink,true),-1,26,0);put(v,label(b,12,dim,false),-1,21,0);return v;
 }
 void tile(String a,String b,String action,Runnable run){
  LinearLayout l=row();put(l,pair(a,b),0,-2,1);put(l,button(action,false,run),78,40,0);l.setOnClickListener(v->run.run());
 }
 void heading(String t){
  LinearLayout l=box(false);put(body,l,-1,60,0);
  if(!key.isEmpty()||full)put(l,button("返回",false,this::onBackPressed),58,39,0);
  else{ImageView logo=new ImageView(this);logo.setImageResource(R.mipmap.app);put(l,logo,34,34,0);}
  put(l,label("  "+t,23,ink,true),0,52,1);gap(8);
 }
 public void onCreate(Bundle b){
  super.onCreate(b);Core.init(this);readVersion();
  if(b!=null){try{pending=new JSONObject(b.getString("pending",""));}catch(JSONException ignored){}tab=b.getInt("tab");full=b.getBoolean("full");key=b.getString("key","");name=b.getString("name","");query=b.getString("query","");openCatalog=b.getBoolean("openCatalog");
   if(b.getBoolean("hasResults")){
    JSONArray results=call("list","search",0).optJSONArray("songs");
    hasResults=results!=null&&results.length()>0;
    if(hasResults)status=results.length()+" 首结果";
   }
  }
  render();
  if(Build.VERSION.SDK_INT>=33&&!getPreferences(0).getBoolean("asked",false)){
   getPreferences(0).edit().putBoolean("asked",true).apply();requestPermissions(new String[]{"android.permission.POST_NOTIFICATIONS"},9);
  }
 }
 protected void onSaveInstanceState(Bundle b){super.onSaveInstanceState(b);if(pending!=null)b.putString("pending",pending.toString());b.putInt("tab",tab);b.putBoolean("full",full);b.putString("key",key);b.putString("name",name);b.putString("query",query);b.putBoolean("openCatalog",openCatalog);b.putBoolean("hasResults",hasResults);}
 protected void onResume(){super.onResume();devices.resume();h.post(ticker);}
 protected void onPause(){h.removeCallbacks(ticker);devices.pause();super.onPause();}
 public void onBackPressed(){
  if(full)full=false;else if(!key.isEmpty())key="";else if(tab!=0)tab=0;else{super.onBackPressed();return;}render();
 }
 void open(String k,String n){key=k;name=n;render();}
 void render(){
  sourceLabels.clear();
  state=call("state");revision=Playback.revision;
  dark=state.optBoolean("dark");ink=dark?0xfff3f5ff:0xff1c2335;dim=dark?0xffadb6ce:0xff616b80;
  paper=dark?0xff252b3b:0xedffffff;blue=dark?0xffafc5ff:0xff4e68b6;tint=dark?0xff363f57:0xffe9edfa;
  root=box(true);root.setBackground(new GradientDrawable(GradientDrawable.Orientation.TL_BR,dark?new int[]{0xff1a2032,0xff121522}:new int[]{0xffe0e6fa,0xfff3f3f8,0xffd6dbea}));
  root.setOnApplyWindowInsetsListener((v,in)->{
   if(Build.VERSION.SDK_INT>=30){Insets x=in.getInsets(WindowInsets.Type.systemBars()|WindowInsets.Type.ime()|WindowInsets.Type.displayCutout());v.setPadding(x.left,x.top,x.right,x.bottom);}
   return in;
  });
  int lightFlags=View.SYSTEM_UI_FLAG_LIGHT_STATUS_BAR;
  if(Build.VERSION.SDK_INT>=27)lightFlags|=View.SYSTEM_UI_FLAG_LIGHT_NAVIGATION_BAR;
  getWindow().getDecorView().setSystemUiVisibility(dark?0:lightFlags);
  getWindow().setNavigationBarColor(dark||Build.VERSION.SDK_INT<27?0xff121522:0xffd6dbea);
  if(Build.VERSION.SDK_INT>=30)getWindow().setDecorFitsSystemWindows(false);
  scroll=new ScrollView(this);scroll.setVerticalScrollBarEnabled(false);put(root,scroll,-1,0,1);
  body=box(true);body.setPadding(dp(16),dp(8),dp(16),dp(16));scroll.addView(body);
  title=artist=elapsed=lyric=heart=null;toggle=cover=null;seek=null;drag=false;lastLine=-2;
  String[] tabs={"音乐库","搜索","队列","设置"};
  JSONObject s=state.optJSONObject("current");if(s==null)full=false;
  heading(full?"正在播放":key.isEmpty()?tabs[tab]:name);
  if(full)player(s);
  else{
   if("devices".equals(key))devices.show(call("peer"));else if(!key.isEmpty())songs(key);
   else if(tab==0)library();else if(tab==1)search();else if(tab==2)songs("queue");else settings();
   if(s!=null)mini(s);
   LinearLayout nav=box(false);nav.setPadding(dp(12),dp(8),dp(12),dp(10));put(root,nav,-1,-2,0);
   for(int i=0;i<4;i++){int n=i;put(nav,button(tabs[i],tab==i,()->{tab=n;open("","");}),0,44,1);}
  }
  setContentView(root);root.requestApplyInsets();tick();
 }
 void library(){
  tile("本地音乐",state.optInt("local")+" 首 · 从设备选择音频","导入",this::pick);
  if(state.optInt("local")>0)tile("设备歌曲","仅访问已选择的文件","查看",()->open("local","本地音乐"));
  tile("最近播放",state.optInt("history")+" 首","查看",()->open("history","最近播放"));
  head("我的收藏");tile("收藏单曲",state.optInt("favorites")+" 首","查看",()->open("favorites","收藏单曲"));
  groups("saved","saved:");
  head("我的歌单");tile("导入在线歌单","粘贴歌单链接或输入 ID","粘贴导入",this::importList);
  groups("playlists","pl:");
 }
 void groups(String group,String prefix){
  JSONArray a=state.optJSONArray(group);if(a==null)return;
  if(group.equals("saved"))head("收藏歌单  ·  "+a.length());
  for(int i=0;i<a.length();i++){JSONObject p=a.optJSONObject(i);String n=p.optString("name");
   tile(n,p.optInt("count")+" 首","打开",()->open(prefix+p.optString("id"),n));}
 }
 void importList(){
  EditText e=new EditText(this);e.setHint("歌单分享链接或 ID");
  new AlertDialog.Builder(this).setTitle("导入在线歌单").setView(e).setNegativeButton("取消",null).setPositiveButton("导入",(d,x)->{
   String v=e.getText().toString().trim();if(v.isEmpty())return;toast("正在导入歌单");
   io.execute(()->{JSONObject result=call("import",v,0);runOnUiThread(()->{if(isDestroyed())return;toast(result.optString("error","已导入我的歌单"));render();});});
  }).show();
 }
 void remove(String k,int i){
  new AlertDialog.Builder(this).setTitle("从当前列表移除？").setMessage("不会删除本地文件或其他收藏。").setNegativeButton("取消",null).setPositiveButton("移除",(d,w)->{call("remove",k,i);if(!k.equals("local"))key="";render();}).show();
 }
 void songs(String k){
  if(k.contains(":")){
   LinearLayout l=row();
   if(k.startsWith("pl:"))put(l,button("收藏歌单",true,()->{JSONObject r=call("collect",k.substring(3),0);toast(r.optString("error","已保存在我的收藏"));}),0,42,1);
   put(l,button("移除歌单",false,()->remove(k,0)),0,42,1);
  }
  JSONArray a=call("list",k,0).optJSONArray("songs");
  if(a==null||a.length()==0){head("这里还没有歌曲");return;}
  append(k,a,0);
 }
 String displayArtist(JSONObject song){
  String artist=text(song,"artist");
  return text(song,"platform").equals("Open")?(artist.isEmpty()?"公开":"公开 · "+artist):artist;
 }
 void append(String k,JSONArray a,int from){
  int end=Math.min(a.length(),from+60);
  for(int i=from;i<end;i++){
   int idx=i;JSONObject s=a.optJSONObject(i);LinearLayout l=row();
   put(l,label(String.valueOf(i+1),13,blue,true),36,40,0);
   put(l,pair(text(s,"title"),displayArtist(s)),0,-2,1);
   long seconds=s.optLong("duration_secs");
   put(l,label(seconds>0?time(seconds*1000):"--:--",12,dim,false),47,40,0);
   l.setOnClickListener(v->Playback.send(this,"play",k,idx));
   TextView menu=button("⋯",false,()->actions(s,k,idx));menu.setTextSize(20);menu.setContentDescription("更多操作");put(l,menu,40,40,0);
   l.setOnLongClickListener(v->{actions(s,k,idx);return true;});
  }
  if(end<a.length()){TextView more=button("查看更多",false,()->{});more.setOnClickListener(v->{body.removeView(v);append(k,a,end);});put(body,more,-1,46,0);}
 }
 void search(){
  LinearLayout l=row();EditText e=new EditText(this);e.setText(query);e.setTextColor(ink);e.setTextSize(16);e.setHintTextColor(dim);e.setHint("歌曲、歌手");e.setSingleLine();e.setBackground(null);
  e.setImeOptions(EditorInfo.IME_ACTION_SEARCH);put(l,e,0,44,1);
  Runnable go=()->{
   if(busy)return;
   String term=e.getText().toString().trim();
   int filter=openCatalog?4:0;
   query=term;hasResults=false;status="";
   if(term.isEmpty()){render();return;}
   getSystemService(InputMethodManager.class).hideSoftInputFromWindow(e.getWindowToken(),0);
   busy=true;status="正在搜索…";render();
   io.execute(()->{
    JSONObject r=call("search",term,filter);
    runOnUiThread(()->{
     if(isDestroyed())return;
     busy=false;
     int count=r.optInt("count");
     hasResults=!r.has("error")&&count>0;
     status=r.optString("error",count>0?count+" 首结果":"未找到歌曲，试试其他关键词");
     if(tab==1&&!full)render();
    });
   });
  };
  e.setOnEditorActionListener((v,a,b)->{go.run();return true;});e.setEnabled(!busy);
  put(l,button(busy?"搜索中":"搜索",true,go),68,40,0);
  LinearLayout scope=box(false);put(body,scope,-1,44,0);
  for(int i=0;i<2;i++){
   boolean open=i==1;
   if(open)put(scope,new View(this),6,1,0);
   TextView choice=button(open?"开放曲库":"综合搜索",openCatalog==open,()->{
    if(!busy&&openCatalog!=open){openCatalog=open;go.run();}
   });
   choice.setSelected(openCatalog==open);choice.setEnabled(!busy);put(scope,choice,0,40,1);
  }
  gap(8);
  TextView info=label(openCatalog
   ?"独立音乐、历史录音与 Keynata Commons 的 CC0 生成器乐。试搜「钢琴」或 Waiting。"
   :"搜索 5 个目录，播放取决于授权和可用音源。",12,dim,false);
  info.setSingleLine(false);put(body,info,-1,-2,0);
  if(!status.isEmpty())head(status);
  if(hasResults)songs("search");
 }
 void setting(String t,String op,String[] opts,int value){
  tile(t,opts[value],"选择",()->new AlertDialog.Builder(this).setTitle(t).setItems(opts,(d,i)->{
   call(op,"",i);if(op.equals("preset")&&Playback.live!=null&&!Playback.live.applyEq(i))toast("此设备暂不支持均衡器");render();
  }).show());
 }
 private boolean checking;
 private String updateStatus="";
 private String versionName="";
 private int versionCode;
 private String abi;
 void readVersion(){
  try{
   android.content.pm.PackageInfo info=getPackageManager().getPackageInfo(getPackageName(),0);
   versionName=info.versionName;versionCode=info.versionCode;
  }catch(android.content.pm.PackageManager.NameNotFoundException ignored){}
  abi=call("device_abi").optString("abi","");
 }
 private void refreshSettings(){
  if(isDestroyed()||isFinishing()||full||tab!=3||!key.isEmpty())return;
  int y=scroll.getScrollY();render();ScrollView current=scroll;
  current.post(()->current.scrollTo(0,y));
 }
 void checkUpdate(){
  if(checking)return;
  checking=true;refreshSettings();
  io.execute(()->{
   JSONObject reply=call("check_update","",versionCode);
   runOnUiThread(()->{
    if(isDestroyed()||isFinishing())return;
    checking=false;
    boolean available=reply.optBoolean("available");
    updateStatus=reply.optString("error",reply.optString("message","检查失败，请重试"));
    refreshSettings();
    if(tab!=3||!key.isEmpty()||full||!hasWindowFocus())return;
    AlertDialog.Builder dialog=new AlertDialog.Builder(this)
      .setTitle(available?"发现新版本":reply.has("error")?"检查更新失败":"检查更新")
      .setMessage(updateStatus+(available?"\n将打开适合 "+abi+" 的 APK 下载链接，安装时需在系统中确认。":""));
    if(available){
     dialog.setNegativeButton("稍后",null).setPositiveButton("下载 APK",(d,i)->{
      try{startActivity(new Intent(Intent.ACTION_VIEW,Uri.parse(reply.optString("url"))));}
      catch(ActivityNotFoundException e){toast("未找到可以下载 APK 的浏览器");}
     });
    }else if(reply.has("error")){
     dialog.setNegativeButton("取消",null).setPositiveButton("重试",(d,i)->checkUpdate());
    }else dialog.setPositiveButton("知道了",null);
    dialog.show();
   });
  });
 }
 void libraryDialog(int index,String name,String saved){
  LinearLayout l=new LinearLayout(this);
  l.setOrientation(LinearLayout.VERTICAL);l.setPadding(dp(20),dp(8),dp(20),0);
  EditText url=new EditText(this),key=new EditText(this);
  url.setHint(index==2?"https://music.example.com/catalog.json":"https://music.example.com");url.setSingleLine();url.setText(saved);
  key.setHint(index==2?"Bearer 令牌（公开目录可留空）":index==0?"OpenSubsonic API Key":"Jellyfin Access Token");
  key.setSingleLine();key.setInputType(InputType.TYPE_CLASS_TEXT|InputType.TYPE_TEXT_VARIATION_PASSWORD);
  key.setSaveEnabled(false);
  l.addView(url);l.addView(key);
  AlertDialog.Builder b=new AlertDialog.Builder(this).setTitle(name).setView(l)
   .setPositiveButton("测试并保存",(d,x)->{
     String u=url.getText().toString().trim(),k=key.getText().toString().trim();
     if(u.isEmpty()||(index!=2&&k.isEmpty())){toast("请输入服务器地址和访问密钥");return;}
     saveLibrary(index,u,k);
   }).setNegativeButton("取消",null);
  if(!saved.isEmpty())b.setNeutralButton("断开",(d,x)->saveLibrary(index,"",""));
  b.show();
 }
 void saveLibrary(int i,String url,String key){
  toast(url.isEmpty()?"正在断开…":"正在检查个人曲库…");
  io.execute(()->{
    String result=LibraryVault.change(getApplicationContext(),i,url,key);
    runOnUiThread(()->{if(isDestroyed())return;toast(result);render();});
  });
 }
 void settings(){
  head("外观与歌词");
  preferenceToggle("深色主题","切换界面配色",state.optBoolean("dark"),on->{call("dark");refreshSettings();});
  preferenceToggle("歌词翻译","有译文时同时显示",state.optBoolean("translate"),on->{call("translate");refreshSettings();});
  head("播放");
  setting("播放音质","quality",new String[]{"标准 128 kbps","高品质 320 kbps","无损 FLAC"},state.optInt("quality"));
  setting("均衡器","preset",EQ,state.optInt("preset"));
  tile("设备互联","公共 P2P 加速与私人共享","管理",()->open("devices","设备互联"));
  sourcePanel();
  tile("音源诊断","本次运行的连接及音频校验结果","查看",this::sourceLog);
  head("曲库连接（可选）");
  for(int n=0;n<3;n++){
    final int i=n;
    String name=i==2?"自定义 HTTPS 曲库":i==0?"Navidrome":"Jellyfin";
    String saved=call("library_address","",i).optString("url");
    tile(name,saved.isEmpty()?(i==2?"填写授权曲库的 JSON 地址":"未连接"):saved,saved.isEmpty()?"连接":"管理",()->libraryDialog(i,name,saved));
  }
  head("歌曲下载");
  setting("下载格式","download_format",Downloads.FORMATS,state.optInt("download_format"));
  if(state.optInt("download_format")==0)setting("下载音质","download_quality",Downloads.QUALITY,state.optInt("download_quality"));
  else tile("下载音质","仅保存原生 FLAC 文件","无损",()->toast("FLAC 仅在有无损原文件时可用"));
  tile("下载目录",Downloads.label(Downloads.folder(this)),"更改",this::folderOptions);
  head("本地缓存");
  String[] limits=new String[101];limits[0]="不限";for(int i=1;i<=100;i++)limits[i]=i+" GB";
  setting("最大缓存","limit",limits,state.optInt("limit"));
  tile("清理缓存",call("cache").optString("size"),"清理",()->new AlertDialog.Builder(this).setTitle("清理已缓存的音频？").setMessage("保留歌单和本地导入的音乐。").setNegativeButton("取消",null).setPositiveButton("清理",(d,w)->{call("clear");render();}).show());
  head("关于 Rust Music");
  tile("版本 "+versionName+" · "+abi,checking?"正在连接 GitHub…":updateStatus.isEmpty()?"当前构建 "+versionCode:updateStatus,checking?"检查中…":"检查更新",this::checkUpdate);
  tile("系统媒体控制","在系统中管理通知和锁屏显示","管理",()->startActivity(new Intent("android.settings.APP_NOTIFICATION_SETTINGS").putExtra("android.provider.extra.APP_PACKAGE",getPackageName())));
 }
 final HashSet<Integer> testingSources=new HashSet<>();
 final HashMap<Integer,TextView> sourceLabels=new HashMap<>();
 long sourceTick;
 void sourceEdit(int id,String action){
  JSONObject result=call("sources",obj("action",action,"i",id));
  if(result.has("error"))toast(result.optString("error"));
  else if(action.equals("forget"))toast("已清除成功记录，保留手动选择");
  refreshSettings();
 }
 void sourceProbe(int id){
  if(!testingSources.add(id))return;
  refreshSettings();
  io.execute(()->{
   JSONObject result=call("sources",obj("action","test","i",id));
   runOnUiThread(()->{
    testingSources.remove(id);
    if(isDestroyed())return;
    if(result.has("error"))toast(result.optString("error"));
    refreshSettings();
   });
  });
 }
 void sourceLog(){
  String log=call("sources",obj("action","log")).optString("log");
  AlertDialog.Builder dialog=new AlertDialog.Builder(this).setTitle("音源诊断 · 本次运行（UTC）")
   .setMessage(log.isEmpty()?"暂无记录，请先测试音源或播放歌曲。":log)
   .setNegativeButton("关闭",null);
  if(!log.isEmpty()){
   dialog.setPositiveButton("复制",(d,w)->((android.content.ClipboardManager)getSystemService(CLIPBOARD_SERVICE)).setPrimaryClip(ClipData.newPlainText("音源诊断",log)));
   dialog.setNeutralButton("清空",(d,w)->call("sources",obj("action","clear_log")));
  }
  dialog.show();
 }
 void playbackToggle(JSONObject prefs,String key,String title,String detail){
  preferenceToggle(title,detail,prefs.optBoolean(key),on->sourceEdit(0,key+(on?"_on":"_off")));
 }
 void preferenceToggle(String title,String detail,boolean enabled,java.util.function.Consumer<Boolean> update){
  LinearLayout l=row();
  put(l,pair(title,detail),0,-2,1);
  Switch control=new Switch(this);
  control.setContentDescription(title);
  control.setChecked(enabled);
  control.setOnCheckedChangeListener((v,on)->update.accept(on));
  put(l,control,60,48,0);
  l.setOnClickListener(v->control.toggle());
 }
 void sourcePanel(){
  head("音源管理");
  JSONObject prefs=call("sources");
  playbackToggle(prefs,"stream","流式播放","校验开头与时长后先播放");
  playbackToggle(prefs,"smart","智能音源排序","参考近期速度和成功率");
  playbackToggle(prefs,"community","社区音源统计","与私人设备交换测速汇总");
  playbackToggle(prefs,"warm","预热下一首","当前歌曲剩余 30 秒时，预解析下一首的播放地址");
  playbackToggle(prefs,"buffer","提前缓冲下一首","预取 256 KiB，消耗额外流量");
  TextView info=label("优先尝试单曲指定和上次成功的音源，速度接近时沿用列表顺序。公开目录按歌名或歌手查找公有领域及 CC0 录音。",12,dim,false);
  info.setSingleLine(false);put(body,info,-1,-2,0);gap(8);
  JSONArray rows=call("sources").optJSONArray("rows");
  if(rows==null)return;
  for(int n=0;n<rows.length();n++){
   JSONObject r=rows.optJSONObject(n);
   int id=r.optInt("id"),pos=n;
   boolean enabled=r.optBoolean("enabled"),connected=r.optBoolean("connected");
   String name=r.optString("name");
   LinearLayout l=row();
   LinearLayout meta=pair((n+1)+"  "+name,testingSources.contains(id)?"测试中…":r.optString("status"));
   TextView sourceName=(TextView)meta.getChildAt(0);
   sourceName.setSingleLine(false);sourceName.setMaxLines(2);sourceName.getLayoutParams().height=-2;
   sourceLabels.put(id,(TextView)meta.getChildAt(1));
   put(l,meta,0,-2,1);
   TextView toggleSource=button(enabled?"已开启":"已关闭",enabled,()->sourceEdit(id,enabled?"disable":"enable"));
   toggleSource.setContentDescription(name+(enabled?" 已开启":" 已关闭"));put(l,toggleSource,65,38,0);
   Runnable more=()->{
    ArrayList<String> actions=new ArrayList<>();
    if(enabled&&connected&&!testingSources.contains(id))actions.add("测试连接");
    if(pos>0)actions.add("上移");
    if(pos+1<rows.length())actions.add("下移");
    new AlertDialog.Builder(this).setTitle(name).setItems(actions.toArray(new String[0]),(d,i)->{
     String a=actions.get(i);
     if(a.equals("测试连接"))sourceProbe(id);else sourceEdit(id,a.equals("上移")?"up":"down");
    }).setNegativeButton("取消",null).show();
   };
   TextView extra=button("⋯",false,more);extra.setContentDescription(name+" 排序和连接测试");
   put(l,new View(this),6,1,0);put(l,extra,42,38,0);
   l.setOnClickListener(v->more.run());
  }
  LinearLayout links=box(false);put(body,links,-1,44,0);
  put(links,button("恢复默认顺序",false,()->sourceEdit(0,"reset")),0,40,1);
  put(links,new View(this),8,1,0);
  put(links,button("清除成功记录",false,()->sourceEdit(0,"forget")),0,40,1);
 }
 void chooseSource(JSONObject song,String k,int idx){
  JSONArray rows=call("sources",obj("song",song)).optJSONArray("rows");
  if(rows==null){toast("无法读取音源");return;}
  ArrayList<String> names=new ArrayList<>();ArrayList<Integer> ids=new ArrayList<>();
  int selected=0;names.add("自动选择");ids.add(-1);
  for(int n=0;n<rows.length();n++){
   JSONObject r=rows.optJSONObject(n);
   if(!r.optBoolean("enabled")||!r.optBoolean("connected"))continue;
   if(r.optBoolean("selected"))selected=ids.size();
   names.add(r.optString("name")+(r.optBoolean("last")?" · 上次成功":""));
   ids.add(r.optInt("id"));
  }
  new AlertDialog.Builder(this).setTitle("切换音源并播放").setSingleChoiceItems(names.toArray(new String[0]),selected,(d,i)->{
   d.dismiss();int id=ids.get(i);
   JSONObject reply=call("sources",obj("song",song,"action",id<0?"auto":"choose","i",id));
   if(reply.has("error"))toast(reply.optString("error"));else Playback.send(this,"play",k,idx);
  }).setNegativeButton("取消",null).show();
 }
 void openOriginal(JSONObject song){
  JSONObject reply=call("official_url",song);
  String error=text(reply,"error");
  if(!error.isEmpty()){toast(error);return;}
  Uri url=Uri.parse(text(reply,"url"));
  if(!"https".equals(url.getScheme())||TextUtils.isEmpty(url.getHost())||url.getUserInfo()!=null){
   toast("这首歌没有可用的原平台链接");return;
  }
  try{startActivity(new Intent(Intent.ACTION_VIEW,url).addCategory(Intent.CATEGORY_BROWSABLE));}
  catch(ActivityNotFoundException|SecurityException e){toast("无法打开原平台，请检查默认浏览器");}
 }
 void actions(JSONObject s,String k,int idx){
  LinkedHashMap<String,Runnable> options=new LinkedHashMap<>();
  options.put("播放",()->Playback.send(this,"play",k,idx));
  options.put("下载 · "+Downloads.description(state),()->export(s));
  String platform=text(s,"platform");
  if(!platform.equals("Local")&&!platform.equals("Open")){
   options.put("切换音源",()->chooseSource(s,k,idx));
   options.put("在原平台打开",()->openOriginal(s));
  }
  if(k.equals("local"))options.put("从本地列表移除",()->remove(k,idx));
  String[] labels=options.keySet().toArray(new String[0]);
  new AlertDialog.Builder(this).setTitle(text(s,"title")).setItems(labels,(d,i)->options.get(labels[i]).run())
   .setNegativeButton("取消",null).show();
 }
 void folderOptions(){
  if(Build.VERSION.SDK_INT<29){pickFolder();return;}
  new AlertDialog.Builder(this).setTitle("下载目录").setItems(new String[]{"下载 / Rust Music","音乐 / Rust Music","选择其他文件夹…"},(d,i)->{
   if(i==2)pickFolder();else{Downloads.change(this,i==0?"Download":"Music");render();}
  }).show();
 }
 void pickFolder(){
  try{startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT_TREE).addFlags(195),12);}
  catch(ActivityNotFoundException e){toast("请启用系统文件管理器");}
 }
 void export(JSONObject song){
  if(Downloads.folder(this).isEmpty()){pending=song;pickFolder();return;}
  Downloads.queue(this,song,state);
 }
 void selectedFolder(int result,Intent data){
  JSONObject song=pending;pending=null;
  if(result!=RESULT_OK||data==null||data.getData()==null)return;
  Uri uri=data.getData();
  try{
   int flags=data.getFlags()&3;
   if((flags&2)==0)throw new SecurityException();
   getContentResolver().takePersistableUriPermission(uri,flags);
   Downloads.change(this,uri.toString());render();
   if(song!=null)export(song);
  }catch(Exception e){toast("无法获得长期写入权限，请改选可写入的子文件夹");}
 }
 void pick(){
  startActivityForResult(new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("audio/*").putExtra(Intent.EXTRA_ALLOW_MULTIPLE,true).addFlags(65),11);
 }
 protected void onActivityResult(int code,int result,Intent data){
  super.onActivityResult(code,result,data);if(code==PeerPanel.CHOOSE){if(result==RESULT_OK&&data!=null)devices.importFile(data.getData());return;}if(code==12){selectedFolder(result,data);return;}if(code!=11||result!=RESULT_OK||data==null)return;
  ArrayList<Uri> uris=new ArrayList<>();ClipData clip=data.getClipData();
  if(clip!=null)for(int i=0;i<clip.getItemCount();i++)uris.add(clip.getItemAt(i).getUri());else if(data.getData()!=null)uris.add(data.getData());
  toast("正在读取音频信息");
  io.execute(()->{
   JSONArray items=new JSONArray();
   for(Uri uri:uris){
    String title="本地音乐",artist="未知歌手",album="";long length=0;
    try{getContentResolver().takePersistableUriPermission(uri,1);}catch(Exception e){try(android.content.res.AssetFileDescriptor fd=getContentResolver().openAssetFileDescriptor(uri,"r")){if(fd==null)continue;}catch(Exception failed){continue;}}
    try(Cursor c=getContentResolver().query(uri,new String[]{OpenableColumns.DISPLAY_NAME},null,null,null)){if(c!=null&&c.moveToFirst())title=c.getString(0);}catch(Exception ignored){}
    MediaMetadataRetriever r=new MediaMetadataRetriever();
    try{
     r.setDataSource(this,uri);String t=r.extractMetadata(7),a=r.extractMetadata(2);
     if(t!=null)title=t;if(a!=null)artist=a;album=r.extractMetadata(1);length=Long.parseLong(r.extractMetadata(9));
    }catch(Exception ignored){}finally{try{r.release();}catch(Exception ignored){}}
    items.put(obj("uri",uri.toString(),"title",title,"artist",artist,"album",album,"duration",length));
   }
   JSONObject res=call("local",obj("items",items));runOnUiThread(()->{
    if(isDestroyed())return;
    if(items.length()==0||res.has("error")||res.optInt("local")==0)toast(res.optString("error","无法取得文件访问权限"));else open("local","本地音乐");
   });
  });
 }
 void image(LinearLayout l,int size){
  cover=new ImageView(this);bg(cover,tint,Math.min(size/4,28));cover.setClipToOutline(true);cover.setScaleType(ImageView.ScaleType.CENTER_CROP);
  cover.setImageResource(R.mipmap.app);LinearLayout.LayoutParams p=new LinearLayout.LayoutParams(dp(size),dp(size));p.gravity=17;l.addView(cover,p);
 }
 void controls(LinearLayout l,int size){
  put(l,icon(R.drawable.prev,"上一首",()->Playback.send(this,"prev","",0)),size,size,0);
  toggle=icon(R.drawable.play,"播放",()->Playback.send(this,"toggle","",0));bg(toggle,0xff526dc0,50);toggle.setColorFilter(Color.WHITE);
  put(l,toggle,size,size,0);
  put(l,icon(R.drawable.next,"下一首",()->Playback.send(this,"next","",0)),size,size,0);
 }
 void mini(JSONObject s){
  LinearLayout wrap=box(false);wrap.setPadding(dp(12),0,dp(12),0);put(root,wrap,-1,70,0);
  LinearLayout l=box(false);bg(l,paper,22);l.setPadding(dp(9),0,dp(5),0);put(wrap,l,-1,-1,0);image(l,50);
  LinearLayout meta=pair("  "+text(s,"title"),"   "+displayArtist(s));put(l,meta,0,-2,1);controls(l,44);
  l.setOnClickListener(v->{full=true;render();});
 }
 void player(JSONObject s){
  int size=Math.max(136,Math.min(295,(int)(getResources().getConfiguration().screenHeightDp*.32)));
  image(body,size);gap(18);
  LinearLayout l=box(false);put(body,l,-1,62,0);put(l,pair(text(s,"title"),displayArtist(s)),0,-2,1);
  heart=button(state.optBoolean("fav")?"已收藏":"收藏",state.optBoolean("fav"),()->{call("heart");render();});put(l,heart,80,40,0);
  lyric=label("",16,blue,true);lyric.setSingleLine(false);lyric.setGravity(17);put(body,lyric,-1,82,0);
  seek=new SeekBar(this);put(body,seek,-1,38,0);seek.setOnSeekBarChangeListener(new SeekBar.OnSeekBarChangeListener(){
   public void onProgressChanged(SeekBar s,int p,boolean user){}
   public void onStartTrackingTouch(SeekBar s){drag=true;}
   public void onStopTrackingTouch(SeekBar s){if(Playback.live!=null)Playback.live.seek(s.getProgress());drag=false;}
  });
  elapsed=label("",13,dim,false);elapsed.setGravity(17);put(body,elapsed,-1,25,0);
  LinearLayout bar=box(false);bar.setGravity(17);put(body,bar,-1,82,0);controls(bar,62);
  LinearLayout foot=box(false);put(body,foot,-1,46,0);
  put(foot,button(MODES[state.optInt("mode")],false,()->{call("mode");render();}),0,43,1);
  put(foot,button("全部歌词",false,this::showLyrics),0,43,1);
  put(foot,button("队列",false,()->{full=false;tab=2;open("","");}),0,43,1);
  gap(10);put(body,button("下载 · "+Downloads.description(state),false,()->export(s)),-1,46,0);
  put(body,label("  仅保存你有权下载的音频",12,dim,false),-1,36,0);
 }
 String line(JSONObject l){String sub=l.optString("sub","");return l.optString("text")+(state.optBoolean("translate")&&!sub.isEmpty()?"\n"+sub:"");}
 void showLyrics(){
  Playback p=Playback.live;if(p==null||p.lines==null||p.lines.length()==0){toast("暂无歌词");return;}
  JSONArray a=p.lines;String[] items=new String[a.length()];for(int i=0;i<items.length;i++)items[i]=line(a.optJSONObject(i));
  AlertDialog dialog=new AlertDialog.Builder(this).setTitle("歌词 · 点按跳转").setItems(items,(d,i)->{if(Playback.live==p&&p.lines==a)p.seek(a.optJSONObject(i).optLong("ms"));}).show();
  dialog.getListView().setSelection(Math.max(0,lastLine-2));
 }
 final Runnable ticker=new Runnable(){public void run(){tick();h.postDelayed(this,400);}};
 void tick(){
  if(!Playback.failure.isEmpty()){toast(Playback.failure);Playback.failure="";}
  if(revision!=Playback.revision){int y=scroll.getScrollY();render();scroll.post(()->scroll.scrollTo(0,y));return;}
  devices.tick();
  if(tab==3&&!full&&key.isEmpty()&&SystemClock.elapsedRealtime()-sourceTick>=1000){
   sourceTick=SystemClock.elapsedRealtime();
   JSONArray rows=call("sources").optJSONArray("rows");
   if(rows!=null)for(int n=0;n<rows.length();n++){
    JSONObject row=rows.optJSONObject(n);int id=row.optInt("id");TextView v=sourceLabels.get(id);
    if(v!=null&&!testingSources.contains(id))v.setText(row.optString("status"));
   }
  }
  if(toggle==null)return;
  Playback p=Playback.live;boolean playing=p!=null&&p.want;
  toggle.setImageResource(playing?R.drawable.pause:R.drawable.play);toggle.setContentDescription(playing?"暂停":"播放");
  if(p!=null&&p.art!=null&&cover.getTag()!=p.art){cover.setImageBitmap(p.art);cover.setTag(p.art);}
  if(!full)return;
  int ms=p==null?0:p.pos(),len=p==null?0:p.duration;
  if(!drag){seek.setMax(Math.max(1,len));seek.setProgress(ms);}
  elapsed.setText(time(ms)+"    /    "+(len>0?time(len):"--:--"));
  if(p==null||p.lines==null||p.lines.length()==0){lyric.setText(p==null?"点击播放":p.lines==null?"正在加载…":"暂无歌词");return;}
  int i=-1;while(i+1<p.lines.length()&&p.lines.optJSONObject(i+1).optLong("ms")<=ms)i++;
  if(i!=lastLine){lastLine=i;lyric.setText(line(p.lines.optJSONObject(Math.max(0,i))));}
 }
}
