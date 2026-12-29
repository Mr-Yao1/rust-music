package music.rust.beta;
import android.app.*;
import android.content.*;
import android.graphics.*;
import android.media.*;
import android.media.audiofx.Equalizer;
import android.media.session.*;
import android.net.Uri;
import android.os.*;
import org.json.*;
import static music.rust.beta.Core.*;

public class Playback extends Service {
 static volatile Playback live;
 static int revision;
 static String failure="";
 final Handler main=new Handler(Looper.getMainLooper());
 MediaSession session;
 MediaPlayer player;
 AudioManager manager;
 AudioFocusRequest focus;
 final AudioAttributes attrs=new AudioAttributes.Builder().setUsage(AudioAttributes.USAGE_MEDIA).setContentType(AudioAttributes.CONTENT_TYPE_MUSIC).build();
 Equalizer eq;
 JSONObject song;
 Bitmap art, fallback;
 JSONArray lines;
 volatile int generation; int duration;
 boolean ready,want,resume,focused;
 static void send(Context c,String op,String key,int i){
  c.startForegroundService(new Intent(c,Playback.class).setAction(op).putExtra("key",key).putExtra("i",i));
 }
 final BroadcastReceiver unplug=new BroadcastReceiver(){
  public void onReceive(Context c,Intent it){pause();}
 };
 public IBinder onBind(Intent i){return null;}
 public void onCreate(){
  super.onCreate();Core.init(this);live=this;
  NotificationChannel ch=new NotificationChannel("music","音乐播放",NotificationManager.IMPORTANCE_LOW);
  ch.setLockscreenVisibility(Notification.VISIBILITY_PUBLIC);
  getSystemService(NotificationManager.class).createNotificationChannel(ch);
  manager=getSystemService(AudioManager.class);
  focus=new AudioFocusRequest.Builder(AudioManager.AUDIOFOCUS_GAIN).setAudioAttributes(attrs).setOnAudioFocusChangeListener(v->{
   if(v==AudioManager.AUDIOFOCUS_GAIN){focused=true;if(resume)start();}
   else {boolean again=want&&v!=AudioManager.AUDIOFOCUS_LOSS;focused=false;pause();resume=again;}
  }).setWillPauseWhenDucked(true).build();
  session=new MediaSession(this,"Rust Music");
  session.setCallback(new MediaSession.Callback(){
   public void onPlay(){start();}
   public void onPause(){pause();}
   public void onStop(){stopSelf();}
   public void onSkipToNext(){choose("next","",0);}
   public void onSkipToPrevious(){choose("prev","",0);}
   public void onSeekTo(long pos){seek(pos);}
  });
  IntentFilter f=new IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY);
  if(Build.VERSION.SDK_INT>=33)registerReceiver(unplug,f,RECEIVER_NOT_EXPORTED);else registerReceiver(unplug,f);
 }
 public int onStartCommand(Intent it,int flags,int id){
  if(it==null)return START_NOT_STICKY;
  String op=it.getAction();
  if("stop".equals(op)){stopSelf();return START_NOT_STICKY;}
  if("toggle".equals(op)&&song!=null){if(want)pause();else start();}
  else choose("toggle".equals(op)?"state":op,it.getStringExtra("key"),it.getIntExtra("i",0));
  return START_NOT_STICKY;
 }
 int pos(){try{return ready?player.getCurrentPosition():0;}catch(Exception e){return 0;}}
 void seek(long ms){if(ready){player.seekTo(ms,MediaPlayer.SEEK_CLOSEST);}}
 void pause(){resume=false;want=false;if(ready)player.pause();publish();}
 final Runnable warmNext=new Runnable(){
  public void run(){
   if(!ready||!want||player==null)return;
   int position=pos();
   if(player.isPlaying())call("warm",obj("pos",position/1000.0,"total",duration/1000.0));
   int untilWarm=duration-position-30000;
   main.postDelayed(this,untilWarm>0?Math.min(untilWarm,2000):2000);
  }
 };
 void start(){
  resume=false;want=true;
  if(ready){
   if(!focused)focused=manager.requestAudioFocus(focus)==AudioManager.AUDIOFOCUS_REQUEST_GRANTED;
   if(!focused){pause();return;}
   player.start();
   main.removeCallbacks(warmNext);main.post(warmNext);
  }
  publish();
 }
 void clear(){
  generation++;want=false;resume=false;
  releasePlayer();streamFailed=false;recorded=false;finalResult=null;
 }
 void error(String message){failure=message;clear();revision++;stopSelf();}
 void choose(String op,String key,int i){
  JSONObject data=call(op,key==null?"":key,i);
  long request=call("source_begin").optLong("request");
  clear();int g=generation;
  song=data.optJSONObject("current");art=null;lines=null;failure="";revision++;
  if(song==null){error(data.optString("error","请先选择歌曲"));return;}
  want=true;publish();
  final JSONObject track=song;
  try{track.put("request",request);}catch(JSONException e){error("无法创建播放请求");return;}
  if(!text(track,"id").startsWith("content://"))watchStream(g,request);
  io.execute(()->{
   Bitmap b=cover(track);
   main.post(()->{if(g==generation&&b!=null){art=b;publish();}});
   JSONArray l=call("lyrics",track).optJSONArray("lines");
   main.post(()->{if(g==generation)lines=l==null?new JSONArray():l;});
  });
  audio.execute(()->{
   if(live!=this||generation!=g)return;
   JSONObject resolved=call("audio",track);
   if(resolved.optString("via").startsWith("备用")&&resolved.optString("uri").startsWith("content:")){
    try(android.content.res.AssetFileDescriptor fd=getContentResolver().openAssetFileDescriptor(Uri.parse(resolved.optString("uri")),"r")){
     if(fd==null)throw new java.io.IOException();
    }catch(Exception e){
     try{JSONObject retry=new JSONObject(track.toString());retry.put("skipLocal",true);resolved=call("audio",retry);}catch(Exception ignored){}
    }
   }
   final JSONObject result=resolved;
   main.post(()->{
    if(g!=generation)return;
    finalResult=result;
    if(result.optString("via").startsWith("备用"))android.widget.Toast.makeText(this,result.optString("via"),android.widget.Toast.LENGTH_SHORT).show();
    if(result.has("error")){error(result.optString("error"));return;}
    if(streamId!=0&&streamId==result.optLong("stream")&&player!=null)return;
    prepare(g,result.optString("uri"),0,0);
   });
  });
 }
 long streamId;
 JSONObject finalResult;
 boolean streamFailed,recorded;
 static final class GrowingAudio extends MediaDataSource {
  final long id,length;
  volatile boolean closed;
  GrowingAudio(long id,long length){this.id=id;this.length=length;}
  @Override public long getSize(){return length;}
  @Override public int readAt(long position,byte[] buffer,int offset,int size) throws java.io.IOException {
   if(closed)return -1;
   int n=readStream(id,position,buffer,offset,size);
   if(n< -1)throw new java.io.IOException("stream closed");
   return n;
  }
  @Override public void close(){closed=true;}
 }
 void watchStream(int g,long request){
  if(g!=generation||live!=this||finalResult!=null||streamFailed)return;
  JSONObject info=call("stream",obj("request",request));
  long id=info.optLong("id");
  if(id!=streamId){
   if(id==0){releasePlayer();publish();}
   else prepare(g,"",id,info.optLong("len"));
  }
  main.postDelayed(()->watchStream(g,request),120);
 }
 void releasePlayer(){
  main.removeCallbacks(warmNext);
  ready=false;streamId=0;duration=0;
  if(eq!=null){eq.release();eq=null;}
  if(player!=null){MediaPlayer old=player;player=null;old.release();}
 }
 void failedPlayer(int g,long id){
  if(g!=generation)return;
  if(id==0){error(text(song,"platform").equals("Open")?"公开录音暂不可用，请稍后再试":"音频不可用，请重新导入或切换音源");return;}
  streamFailed=true;releasePlayer();
  if(finalResult!=null&&!finalResult.has("error"))prepare(g,finalResult.optString("uri"),0,0);
  else publish();
 }
 void prepare(int g,String uri,long id,long len){
  releasePlayer();
  streamId=id;
  try{
   MediaPlayer p=player=new MediaPlayer();
   p.setWakeMode(this,PowerManager.PARTIAL_WAKE_LOCK);p.setAudioAttributes(attrs);
   p.setOnErrorListener((m,x,y)->{if(g==generation&&player==m)failedPlayer(g,id);return true;});
   p.setOnCompletionListener(m->{
    if(g!=generation||player!=m)return;
    if(id!=0&&finalResult==null){failedPlayer(g,id);return;}
    choose("complete","",0);
   });
   p.setOnSeekCompleteListener(m->{if(g==generation&&player==m)publish();});
   p.setOnPreparedListener(m->{
    if(g!=generation||player!=m)return;
    duration=m.getDuration();
    if(duration<=0)duration=song.optInt("duration_secs")*1000;
    ready=true;applyEq(call("state").optInt("preset"));
    if(!recorded){call("started");revision++;recorded=true;}
    if(want)start();else publish();
   });
   if(id!=0)p.setDataSource(new GrowingAudio(id,len));
   else if(uri.startsWith("content:"))p.setDataSource(this,Uri.parse(uri));else p.setDataSource(uri);
   p.prepareAsync();
  }catch(Exception e){failedPlayer(g,id);}
 }
 Bitmap cover(JSONObject s){
  try{
   byte[] bytes;
   if(text(s,"id").startsWith("content:")){
    MediaMetadataRetriever r=new MediaMetadataRetriever();
    try{r.setDataSource(this,Uri.parse(text(s,"id")));bytes=r.getEmbeddedPicture();}finally{r.release();}
   }else{
    String path=call("art",s).optString("path");
    if(path.isEmpty()||new java.io.File(path).length()>12000000)return null;
    bytes=java.nio.file.Files.readAllBytes(new java.io.File(path).toPath());
   }
   if(bytes==null)return null;
   BitmapFactory.Options o=new BitmapFactory.Options();o.inJustDecodeBounds=true;
   BitmapFactory.decodeByteArray(bytes,0,bytes.length,o);o.inJustDecodeBounds=false;o.inSampleSize=1;
   while(Math.max(o.outWidth,o.outHeight)/o.inSampleSize>720)o.inSampleSize*=2;
   return BitmapFactory.decodeByteArray(bytes,0,bytes.length,o);
  }catch(Exception e){return null;}
 }
 boolean applyEq(int n){
  if(!ready)return true;
  try{
   if(n==0){if(eq!=null)eq.setEnabled(false);return true;}
   if(eq==null)eq=new Equalizer(0,player.getAudioSessionId());
   int[][] curves={{},{5,3,0,0,-1},{-2,-1,3,4,1},{4,2,-2,2,4},{-1,2,3,1,2},{2,0,0,2,3},{5,2,-1,1,5}};
   short[] range=eq.getBandLevelRange();
   for(short i=0;i<eq.getNumberOfBands();i++){
    int f=eq.getCenterFreq(i)/1000;
    eq.setBandLevel(i,(short)Math.max(range[0],Math.min(range[1],100*curves[n][f<120?0:f<500?1:f<2000?2:f<7000?3:4])));
   }
   return eq.setEnabled(true)==0;
  }catch(Exception e){return false;}
 }
 Notification.Action button(int icon,String title,String op){
  PendingIntent p=PendingIntent.getService(this,icon,new Intent(this,Playback.class).setAction(op),PendingIntent.FLAG_IMMUTABLE);
  return new Notification.Action.Builder(android.graphics.drawable.Icon.createWithResource(this,icon),title,p).build();
 }
 Bitmap placeholder(){
  if(fallback==null){
   fallback=Bitmap.createBitmap(768,768,Bitmap.Config.ARGB_8888);
   Canvas c=new Canvas(fallback);
   Paint paint=new Paint(Paint.ANTI_ALIAS_FLAG|Paint.FILTER_BITMAP_FLAG);
   paint.setShader(new LinearGradient(80,210,650,566,0xff263660,0xff849bea,Shader.TileMode.CLAMP));
   c.drawPaint(paint);paint.setShader(null);
   paint.setStyle(Paint.Style.STROKE);paint.setStrokeWidth(2);paint.setColor(0x30ffffff);
   for(int i=102;i<410;i+=23)c.drawCircle(508,384,i,paint);
   Bitmap r=BitmapFactory.decodeResource(getResources(),R.mipmap.app);
   c.drawBitmap(r,null,new Rect(425,301,591,467),null);
  }
  return fallback;
 }
 void publish(){
  if(song==null||live!=this)return;
  String title=text(song,"title"),artist=text(song,"artist");
  Bitmap b=art==null?placeholder():art;
  session.setMetadata(new MediaMetadata.Builder().putString(MediaMetadata.METADATA_KEY_TITLE,title)
   .putString(MediaMetadata.METADATA_KEY_ARTIST,artist).putString(MediaMetadata.METADATA_KEY_ALBUM,text(song,"album"))
   .putLong(MediaMetadata.METADATA_KEY_DURATION,ready?duration:song.optLong("duration_secs")*1000)
   .putBitmap(MediaMetadata.METADATA_KEY_ALBUM_ART,b).build());
  session.setPlaybackState(new PlaybackState.Builder().setActions(PlaybackState.ACTION_PLAY|PlaybackState.ACTION_PAUSE|
   PlaybackState.ACTION_PLAY_PAUSE|PlaybackState.ACTION_SKIP_TO_NEXT|PlaybackState.ACTION_SKIP_TO_PREVIOUS|PlaybackState.ACTION_SEEK_TO|PlaybackState.ACTION_STOP)
   .setState(!want?PlaybackState.STATE_PAUSED:ready?PlaybackState.STATE_PLAYING:PlaybackState.STATE_BUFFERING,pos(),want&&ready?1:0).build());
  PendingIntent open=PendingIntent.getActivity(this,0,new Intent(this,MainActivity.class),PendingIntent.FLAG_IMMUTABLE);
  session.setSessionActivity(open);session.setActive(true);
  Notification n=new Notification.Builder(this,"music").setSmallIcon(R.drawable.note).setContentTitle(title)
   .setContentText(artist).setContentIntent(open).setLargeIcon(b).setVisibility(Notification.VISIBILITY_PUBLIC)
   .setCategory(Notification.CATEGORY_TRANSPORT).setOngoing(want).setOnlyAlertOnce(true)
   .addAction(button(R.drawable.prev,"上一首","prev")).addAction(button(want?R.drawable.pause:R.drawable.play,want?"暂停":"播放","toggle"))
   .addAction(button(R.drawable.next,"下一首","next")).addAction(button(R.drawable.close,"停止","stop"))
   .setStyle(new Notification.MediaStyle().setMediaSession(session.getSessionToken()).setShowActionsInCompactView(0,1,2)).build();
  startForeground(7,n);
 }
 public void onDestroy(){
  live=null;call("source_begin");clear();revision++;manager.abandonAudioFocusRequest(focus);unregisterReceiver(unplug);
  session.release();stopForeground(STOP_FOREGROUND_REMOVE);super.onDestroy();
 }
}
