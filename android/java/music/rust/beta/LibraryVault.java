package music.rust.beta;

import android.content.Context;
import android.security.keystore.KeyGenParameterSpec;
import android.security.keystore.KeyProperties;
import android.util.Base64;
import java.nio.charset.StandardCharsets;
import java.security.KeyStore;
import javax.crypto.Cipher;
import javax.crypto.KeyGenerator;
import javax.crypto.SecretKey;
import javax.crypto.spec.GCMParameterSpec;
import org.json.JSONObject;

final class LibraryVault {
    private static final String ALIAS="rustmusic.library";
    private static boolean loaded;
    private static SecretKey key() throws Exception {
        KeyStore store=KeyStore.getInstance("AndroidKeyStore");
        store.load(null);
        if(store.containsAlias(ALIAS))return (SecretKey)store.getKey(ALIAS,null);
        KeyGenerator gen=KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES,"AndroidKeyStore");
        gen.init(new KeyGenParameterSpec.Builder(ALIAS,KeyProperties.PURPOSE_ENCRYPT|KeyProperties.PURPOSE_DECRYPT)
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM).setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE).build());
        return gen.generateKey();
    }
    private static void restoreOne(Context c,int i) throws Exception {
        String text=c.getSharedPreferences(ALIAS,0).getString("server"+i,null);
        JSONObject arg=Core.obj("i",i);
        if(text!=null){
            String[] parts=text.split(":");
            Cipher cipher=Cipher.getInstance("AES/GCM/NoPadding");
            cipher.init(Cipher.DECRYPT_MODE,key(),new GCMParameterSpec(128,Base64.decode(parts[0],Base64.NO_WRAP)));
            cipher.updateAAD(new byte[]{(byte)i});
            arg=new JSONObject(new String(cipher.doFinal(Base64.decode(parts[1],Base64.NO_WRAP)),StandardCharsets.UTF_8));
        }
        Core.call("library_restore",arg);
    }
    static synchronized void restore(Context c){
        if(loaded)return;
        loaded=true;
        for(int i=0;i<3;i++)try{restoreOne(c,i);}catch(Exception ignored){}
    }
    static synchronized String change(Context c,int i,String url,String token){
        JSONObject arg=Core.obj("i",i,"url",url,"key",token);
        JSONObject reply=Core.call("library_test",arg);
        if(!reply.optBoolean("ok"))return reply.optString("error","连接失败");
        try{
            android.content.SharedPreferences.Editor edit=c.getSharedPreferences(ALIAS,0).edit();
            if(url.isEmpty())edit.remove("server"+i);
            else{
                Cipher cipher=Cipher.getInstance("AES/GCM/NoPadding");
                cipher.init(Cipher.ENCRYPT_MODE,key());
                cipher.updateAAD(new byte[]{(byte)i});
                byte[] data=cipher.doFinal(arg.toString().getBytes(StandardCharsets.UTF_8));
                edit.putString("server"+i,Base64.encodeToString(cipher.getIV(),Base64.NO_WRAP)+":"+Base64.encodeToString(data,Base64.NO_WRAP));
            }
            if(!edit.commit())return "保存失败";
            Core.call("library_restore",arg);
            return url.isEmpty()?"已断开曲库":"曲库连接成功";
        }catch(Exception e){return "无法安全保存曲库密钥";}
    }

    // The Noise identity has its own purpose tag, independent of library credentials.
    static synchronized String unlockPeer(Context c){
        byte[] raw=null;
        try{
            android.content.SharedPreferences prefs=c.getSharedPreferences(ALIAS,0);
            String stored=prefs.getString("peer-v1",null);
            Cipher cipher=Cipher.getInstance("AES/GCM/NoPadding");
            byte[] aad="rustmusic.device.v1".getBytes(StandardCharsets.UTF_8);
            if(stored==null){
                raw=new byte[32];new java.security.SecureRandom().nextBytes(raw);
                cipher.init(Cipher.ENCRYPT_MODE,key());
                cipher.updateAAD(aad);
                String text=Base64.encodeToString(cipher.getIV(),Base64.NO_WRAP)+":"+
                            Base64.encodeToString(cipher.doFinal(raw),Base64.NO_WRAP);
                if(!prefs.edit().putString("peer-v1",text).commit())return "设备密钥保存失败";
            }else{
                String[] parts=stored.split(":");
                cipher.init(Cipher.DECRYPT_MODE,key(),new GCMParameterSpec(128,Base64.decode(parts[0],Base64.NO_WRAP)));
                cipher.updateAAD(aad);
                raw=cipher.doFinal(Base64.decode(parts[1],Base64.NO_WRAP));
            }
            String alphabet="0123456789abcdef";
            StringBuilder id=new StringBuilder(64);
            for(byte b:raw)id.append(alphabet.charAt((b&255)>>>4)).append(alphabet.charAt(b&15));
            return Core.call("peer",Core.obj("action","identity","key",id.toString())).optString("error","");
        }catch(Exception e){return "无法从 Android 密钥库解锁设备";}
        finally{if(raw!=null)java.util.Arrays.fill(raw,(byte)0);}
    }
}
