package music.rust.beta;

import android.content.Context;
import org.json.*;
import java.util.concurrent.*;

final class Core {
 static { System.loadLibrary("rustmusic"); }
 static native int readStream(long id,long offset,byte[] dst,int start,int count);
 private static native String invoke(String body);
 static final ExecutorService io=Executors.newFixedThreadPool(4);
 static final ExecutorService audio=new ThreadPoolExecutor(2,2,0L,TimeUnit.MILLISECONDS,new ArrayBlockingQueue<Runnable>(1),new ThreadPoolExecutor.DiscardOldestPolicy());
 static void init(Context c){call("init",c.getFilesDir().getAbsolutePath(),0);LibraryVault.restore(c);}
 static JSONObject obj(Object... kv){
  JSONObject o=new JSONObject();
  try{for(int i=0;i<kv.length;i+=2)o.put((String)kv[i],kv[i+1]);}catch(JSONException e){throw new IllegalArgumentException(e);}return o;
 }
 static JSONObject call(String op){return call(op,new JSONObject());}
 static JSONObject call(String op,String key,int n){return call(op,obj("key",key,"i",n));}
 static JSONObject call(String op,JSONObject params){
  try{return new JSONObject(invoke(obj("op",op,"arg",params).toString()));}
  catch(Exception e){return obj("error","处理失败，请稍后重试");}
 }
 static String text(JSONObject song,String key){return song==null?"":song.optString(key,"");}
 static String id(JSONObject s){return text(s,"platform")+":"+text(s,"id");}
 static String time(long ms){return String.format(java.util.Locale.ROOT,"%02d:%02d",Math.max(0,ms)/60000,Math.max(0,ms)/1000%60);}
}
