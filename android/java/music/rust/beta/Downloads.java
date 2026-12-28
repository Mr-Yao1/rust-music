package music.rust.beta;
import android.content.*;
import android.net.Uri;
import android.os.*;
import android.provider.*;
import android.widget.Toast;
import java.io.*;
import java.util.concurrent.*;
import org.json.JSONObject;
import static music.rust.beta.Core.*;

final class Downloads {
 static final String[] FORMATS={"MP3","FLAC"};
 static final int[] RATES={320,256,192,128};
 static final String[] QUALITY={"极高 320 kbps","高品质 256 kbps","较高 192 kbps","标准 128 kbps"};
 static final ExecutorService worker=Executors.newSingleThreadExecutor();
 static final java.util.Set<String> jobs=ConcurrentHashMap.newKeySet();
 static final Handler main=new Handler(Looper.getMainLooper());
 static String folder(Context c){return c.getSharedPreferences("export",0).getString("folder",Build.VERSION.SDK_INT>=29?"Download":"");}
 static String label(String path){
  if(path.equals("Music"))return "音乐 / Rust Music";
  if(path.equals("Download"))return "下载 / Rust Music";
  if(path.isEmpty())return "请选择文件夹";
  return DocumentsContract.getTreeDocumentId(Uri.parse(path)).replace("primary:","内部存储 / ");
 }
 static void change(Context c,String path){
  c.getSharedPreferences("export",0).edit().putString("folder",path).apply();
 }
 static String description(JSONObject s){
  return s.optInt("download_format")==1?"FLAC 原音质":"MP3 · "+RATES[s.optInt("download_quality")]+" kbps";
 }
 static void notify(Context c,String message){main.post(()->Toast.makeText(c,message,Toast.LENGTH_LONG).show());}
 static void queue(Context c,JSONObject song,JSONObject settings){
  final Context app=c.getApplicationContext();
  final String path=folder(c);
  final int rate=settings.optInt("download_format")==1?0:RATES[settings.optInt("download_quality")];
  String job=id(song)+":"+rate+":"+path;
  if(!jobs.add(job)){notify(app,"已在下载队列中");return;}
  notify(app,"已加入下载队列 · "+description(settings));
  worker.execute(()->{
   try{save(app,song,path,rate);}
   catch(SecurityException e){notify(app,"文件夹授权已失效，请在设置中重新选择");}
   catch(Exception e){notify(app,"保存失败，请检查文件访问权限和剩余空间");}
   finally{jobs.remove(job);}
  });
 }
 static void copy(InputStream input,OutputStream output)throws IOException{
  if(input==null||output==null)throw new IOException();
  byte[] buf=new byte[65536];int n;
  while((n=input.read(buf))!=-1)output.write(buf,0,n);
  output.flush();
 }
 static void save(Context c,JSONObject song,String folder,int rate)throws Exception{
  String base=(text(song,"artist")+" - "+text(song,"title")).replaceAll("[\\p{Cntrl}/:*?\"<>|]","_").replace('\\','_')
    .replaceFirst("(?i)\\.(wav|mp3|flac|ogg|m4a|mp4|aac)$","");
  if(base.codePointCount(0,base.length())>56)base=base.substring(0,base.offsetByCodePoints(0,56));
  String name=base+(rate==0?".flac":".mp3");
  String mime=rate==0?"audio/flac":"audio/mpeg";
  ContentResolver cr=c.getContentResolver();
  File in=File.createTempFile("input-",".audio",c.getCacheDir()),out=null;
  try{
   out=File.createTempFile("output-",".audio",c.getCacheDir());
   if(text(song,"id").startsWith("content:")){
    try(InputStream src=cr.openInputStream(Uri.parse(text(song,"id")));OutputStream dst=new FileOutputStream(in)){copy(src,dst);}
   }
   JSONObject result=call("export",obj("song",song,"source",in.getAbsolutePath(),"target",out.getAbsolutePath(),"kbps",rate));
   if(!result.optBoolean("ok")||out.length()==0){notify(c,result.optString("error","音频保存失败"));return;}
   boolean custom=folder.startsWith("content:");
   Uri dest;
   if(custom){
    Uri tree=Uri.parse(folder);
    dest=DocumentsContract.createDocument(cr,DocumentsContract.buildDocumentUriUsingTree(tree,DocumentsContract.getTreeDocumentId(tree)),mime,name);
   }else{
    ContentValues v=new ContentValues();
    v.put("_display_name",name);v.put("mime_type",mime);
    v.put("relative_path",folder+"/Rust Music/");v.put("is_pending",1);
    dest=cr.insert(folder.equals("Music")?MediaStore.Audio.Media.EXTERNAL_CONTENT_URI:MediaStore.Downloads.EXTERNAL_CONTENT_URI,v);
   }
   if(dest==null)throw new IOException();
   boolean done=false;
   try{
    try(InputStream src=new FileInputStream(out);OutputStream sink=cr.openOutputStream(dest,"w")){copy(src,sink);}
    if(!custom){
     ContentValues v=new ContentValues();v.put("is_pending",0);
     if(cr.update(dest,v,null,null)!=1)throw new IOException();
    }
    done=true;
    notify(c,"已保存到 "+label(folder)+" · "+name);
   }finally{if(!done){if(custom)DocumentsContract.deleteDocument(cr,dest);else cr.delete(dest,null,null);}}
  }finally{in.delete();if(out!=null)out.delete();}
 }
}
