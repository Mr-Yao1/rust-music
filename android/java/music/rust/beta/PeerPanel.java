package music.rust.beta;

import android.app.AlertDialog;
import android.content.*;
import android.content.res.ColorStateList;
import android.database.Cursor;
import android.net.*;
import android.os.*;
import android.provider.OpenableColumns;
import android.text.InputType;
import android.widget.*;
import org.json.*;
import java.io.*;
import java.util.Locale;
import static music.rust.beta.Core.*;

final class PeerPanel {
    static final int CHOOSE=71;
    private final MainActivity a;
    private boolean foreground, unlocked, enabled, meshEnabled, importing, unlocking;
    private TextView meshStatus, meshTraffic;
    private long nextPoll, nextNetwork;
    private int visible=24;
    private String previous="";
    private PeerDiscovery discovery,meshDiscovery;
    private long meshRetry;
    private int listenerChecks;
    private boolean watchingNetwork,watchingPower;
    private final ConnectivityManager.NetworkCallback networkChanged=new ConnectivityManager.NetworkCallback(){
        @Override public void onCapabilitiesChanged(Network n,NetworkCapabilities capabilities){environmentChanged();}
        @Override public void onLost(Network n){environmentChanged();}
    };
    private final BroadcastReceiver powerChanged=new BroadcastReceiver(){
        @Override public void onReceive(Context context,Intent intent){environmentChanged();}
    };
    private String discoveryName="";
    private boolean notified;
    PeerPanel(MainActivity owner){a=owner;}

    private boolean shown(){return !a.full&&"devices".equals(a.key);}
    void resume(){
        foreground=true;
        JSONObject s=call("peer");
        enabled=s.optBoolean("enabled");
        meshEnabled=s.optBoolean("mesh_enabled");
        if(enabled&&!unlocked)unlock(false);
        listenerChecks=0;
        observe();
        if(enabled||meshEnabled)network();
        nextPoll=0;
    }
    void pause(){
        foreground=false;
        stopDiscovery();
        observe();
        if(enabled||meshEnabled)network();
    }
    private void environmentChanged(){
        listenerChecks=0;
        if(foreground&&(enabled||meshEnabled))network();
    }
    private void observe(){
        ConnectivityManager cm;
        try{cm=a.getSystemService(ConnectivityManager.class);}
        catch(RuntimeException unavailable){cm=null;}
        if(foreground&&(enabled||meshEnabled)){
            if(!watchingNetwork&&cm!=null)try{
                cm.registerDefaultNetworkCallback(networkChanged,a.h);
                watchingNetwork=true;
            }catch(RuntimeException ignored){}
            if(!watchingPower)try{
                IntentFilter f=new IntentFilter(PowerManager.ACTION_POWER_SAVE_MODE_CHANGED);
                if(Build.VERSION.SDK_INT>=33)a.registerReceiver(powerChanged,f,Context.RECEIVER_NOT_EXPORTED);
                else a.registerReceiver(powerChanged,f);
                watchingPower=true;
            }catch(RuntimeException ignored){}
        }else{
            if(watchingNetwork&&cm!=null)try{cm.unregisterNetworkCallback(networkChanged);}catch(RuntimeException ignored){}
            if(watchingPower)try{a.unregisterReceiver(powerChanged);}catch(RuntimeException ignored){}
            watchingNetwork=watchingPower=false;
            stopMesh();
        }
    }
    private void stopMesh(){
        if(meshDiscovery!=null){meshDiscovery.stop();meshDiscovery=null;}
    }
    private void publicDiscovery(JSONObject s){
        if(!foreground||!meshEnabled||!s.optBoolean("mesh_lan")){
            stopMesh();
            return;
        }
        if(meshDiscovery!=null||SystemClock.elapsedRealtime()<meshRetry)return;
        meshDiscovery=PeerDiscovery.publicSession(a,()->{
            meshRetry=SystemClock.elapsedRealtime()+60000;
            stopMesh();
        });
    }
    private void network(){
        boolean wifi=false,low=true;
        try{
            ConnectivityManager cm=a.getSystemService(ConnectivityManager.class);
            NetworkCapabilities c=cm.getNetworkCapabilities(cm.getActiveNetwork());
            wifi=c!=null&&(c.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)||c.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET));
            low=a.getSystemService(PowerManager.class).isPowerSaveMode();
        }catch(RuntimeException ignored){}
        JSONObject env=call("peer",obj("action","env","foreground",foreground,"wifi",wifi,"low",low));
        boolean waiting=false;
        if(foreground&&meshEnabled){
            JSONObject s=env.has("mesh_lan")?env:call("peer");
            publicDiscovery(s);
            if(s.optBoolean("mesh_lan"))listenerChecks=0;
            else waiting=wifi&&!low&&listenerChecks++<3;
        }else stopMesh();
        nextNetwork=SystemClock.elapsedRealtime()+(waiting?1200:watchingNetwork&&watchingPower?15000:2400);
    }
    private void stopDiscovery(){
        if(discovery!=null){discovery.stop();discovery=null;}
    }
    private void discover(JSONObject s){
        String name=s.optString("name");
        if(!foreground||!shown()||!s.optBoolean("active")||s.optInt("pairing")<=0){
            stopDiscovery();notified=false;return;
        }
        if(discovery!=null&&name.equals(discoveryName))return;
        stopDiscovery();
        discoveryName=name;
        discovery=new PeerDiscovery(a,name,s.optInt("port"),()->{
            if(!notified&&foreground&&shown()){a.toast("自动发现不可用，可输入对方地址配对");notified=true;}
        });
    }
    void tick(){
        if(!foreground)return;
        long now=SystemClock.elapsedRealtime();
        if((enabled||meshEnabled)&&now>=nextNetwork)network();
        if(!shown()){meshStatus=meshTraffic=null;stopDiscovery();return;}
        if(now<nextPoll)return;
        nextPoll=now+800;
        JSONObject s=call("peer");
        discover(s);
        publicDiscovery(s);
        if(!previous.equals(contentKey(s)))repaint(s);
        else updateMesh(s);
    }
    private void repaint(JSONObject s){
        if(!shown()||a.isDestroyed())return;
        int y=a.scroll.getScrollY();
        a.body.removeAllViews();
        a.heading("设备互联");
        show(s);
        a.scroll.post(()->{if(shown())a.scroll.scrollTo(0,y);});
    }
    private void unlock(boolean activate){
        if(unlocking)return;
        unlocking=true;
        io.execute(()->{
            String error=LibraryVault.unlockPeer(a.getApplicationContext());
            a.runOnUiThread(()->{
                unlocking=false;
                if(a.isDestroyed())return;
                if(!error.isEmpty()){a.toast(error);repaint(call("peer"));return;}
                unlocked=true;
                if(!foreground)return;
                network();
                if(activate)act("enabled","on",true);else repaint(call("peer"));
            });
        });
    }
    private void act(String operation,Object... args){
        JSONObject p=obj(args);
        try{p.put("action",operation);}catch(JSONException e){return;}
        JSONObject s=call("peer",p);
        if(s.has("error")){a.toast(s.optString("error"));s=call("peer");}
        enabled=s.optBoolean("enabled");
        meshEnabled=s.optBoolean("mesh_enabled");
        observe();
        publicDiscovery(s);
        if(meshEnabled&&!s.optBoolean("mesh_lan")){listenerChecks=0;nextNetwork=0;}
        repaint(s);discover(s);
    }
    private void toggle(JSONObject s,String key,String title,String subtitle){
        boolean value=s.optBoolean(key);
        LinearLayout row=a.row();
        a.put(row,a.pair(title,subtitle),0,-2,1);
        Switch control=new Switch(a);control.setChecked(value);control.setContentDescription(title);
        int[][] states={{android.R.attr.state_checked},{}};
        control.setThumbTintList(new ColorStateList(states,new int[]{a.blue,a.dark?0xffbac0ce:0xfff9fafe}));
        control.setTrackTintList(new ColorStateList(states,new int[]{a.dark?0xff536ba7:0xffbecbf2,a.dark?0xff606675:0xffbbc1cf}));
        control.setOnCheckedChangeListener((v,on)->{
            if(on&&"enabled".equals(key)&&!unlocked){v.setEnabled(false);unlock(true);}
            else{
                if(on&&("enabled".equals(key)||"mesh_enabled".equals(key)))network();
                act(key,"on",on);
            }
        });
        a.put(row,control,60,48,0);
        row.setOnClickListener(v->{if(control.isEnabled())control.toggle();});
    }
    private void note(String text){
        if(text.isEmpty())return;
        TextView v=a.label(text,13,a.dim,false);v.setSingleLine(false);
        a.put(a.body,v,-1,-2,0);a.gap(7);
    }
    private void edit(String title,String op,String current,String hint){
        EditText entry=new EditText(a);entry.setSingleLine();entry.setHint(hint);entry.setText(current);entry.setSelection(current.length());
        if("pair".equals(op))entry.setInputType(InputType.TYPE_CLASS_TEXT|InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS);
        new AlertDialog.Builder(a).setTitle(title).setView(entry).setNegativeButton("取消",null)
            .setPositiveButton("确定",(d,w)->act(op,"id",entry.getText().toString().trim())).show();
    }
    private void confirm(String title,String message,Runnable yes){
        new AlertDialog.Builder(a).setTitle(title).setMessage(message).setNegativeButton("取消",null)
            .setPositiveButton("确认",(d,w)->yes.run()).show();
    }
    private static JSONArray rows(JSONObject s,String key){
        JSONArray r=s.optJSONArray(key);return r==null?new JSONArray():r;
    }
    private static String size(long bytes){
        if(bytes<1024)return bytes+" B";
        if(bytes<1048576)return (bytes/1024)+" KiB";
        if(bytes<1073741824)return String.format(Locale.ROOT,"%.1f MiB",bytes/1048576.0);
        return String.format(Locale.ROOT,"%.2f GiB",bytes/1073741824.0);
    }

    private void manage(JSONObject device){
        String id=device.optString("id");
        boolean paused=device.optBoolean("paused");
        String[] menu={paused?"恢复节点":"暂停节点","修改地址并验证重连","取消配对"};
        new AlertDialog.Builder(a).setTitle(device.optString("name")+"  ·  "+id.substring(0,8)+"\n↑ "+size(device.optLong("up_rate"))+"/s   ↓ "+size(device.optLong("down_rate"))+"/s")
            .setItems(menu,(d,i)->{
                if(i==0)act("pause_peer","id",id,"on",!paused);
                else if(i==1){
                    if(paused||!enabled){a.toast("请先启用互联并恢复此设备");return;}
                    EditText entry=new EditText(a);entry.setSingleLine();
                    entry.setText(device.optString("addr"));entry.setSelection(entry.length());
                    new AlertDialog.Builder(a).setTitle("验证设备后更新地址").setView(entry)
                        .setNegativeButton("取消",null).setPositiveButton("重连",(dialog,w)->act("reconnect","id",id,"addr",entry.getText().toString().trim())).show();
                }else confirm("取消配对？","停止此设备的传输和统计交换，保留已完成的离线副本。",()->act("forget","id",id));
            }).show();
    }
    private static String limitLabel(String key,int v){
        if(v==0)return "不限";
        if(key.equals("connections"))return v+" 个";
        if(key.equals("quota"))return v+" GiB";
        return v>=1024?(v/1024)+" MiB/s":v+" KiB/s";
    }
    private void choice(JSONObject s,String title,String key,int[] values){
        String[] names=new String[values.length];
        int selected=0;
        for(int i=0;i<values.length;i++){
            names[i]=limitLabel(key,values[i]);
            if(values[i]==s.optInt(key))selected=i;
        }
        final int current=selected;
        a.tile(title,limitLabel(key,s.optInt(key)),"调整",()->new AlertDialog.Builder(a)
            .setTitle(title).setSingleChoiceItems(names,current,(d,i)->{d.dismiss();act("limit","id",key,"value",values[i]);})
            .setNegativeButton("取消",null).show());
    }
    private void limits(JSONObject s){
        JSONObject stats=s.optJSONObject("traffic");
        if(stats==null)return;
        a.head("私人互联的带宽与存储  ·  "+s.optInt("active_count")+" / "+s.optInt("connections")+" 连接");
        note("↑ "+size(stats.optLong("up_rate"))+"/s    ↓ "+size(stats.optLong("down_rate"))+"/s\n本次运行  ↑ "+size(stats.optLong("session_up"))+"    ↓ "+size(stats.optLong("session_down")));
        a.tile("累计互联流量","↑ "+size(stats.optLong("up"))+"   ↓ "+size(stats.optLong("down")),"清零",()->confirm("清零流量统计？","文件、配对和限速设置保持不变。",()->act("reset_stats")));
        int[] speed={0,64,128,256,512,1024,2048,4096,8192,16384,32768,65536};
        choice(s,"上传总限速","up_limit",speed);
        choice(s,"下载总限速","down_limit",speed);
        choice(s,"并发连接上限","connections",new int[]{1,2,3,4,5,6,7,8,9,10,11,12});
        choice(s,"共享空间上限","quota",new int[]{1,2,4,8,16,0});
        note("已用与预留 "+size(s.optLong("used"))+"，包含未完成的下载。");
    }
    // Update volatile counters in place, keeping scroll, focus and active gestures intact.
    private static String contentKey(JSONObject s){
        try{
            JSONObject stable=new JSONObject();
            java.util.Iterator<String> keys=s.keys();
            while(keys.hasNext()){
                String k=keys.next();
                if(!k.startsWith("mesh_")||"mesh_enabled".equals(k))stable.put(k,s.opt(k));
            }
            return stable.toString();
        }catch(JSONException ignored){return s.toString();}
    }
    private TextView metric(LinearLayout column,int font,int color,boolean bold){
        TextView t=a.label("",font,color,bold);
        t.setSingleLine(false);t.setMaxLines(3);
        a.put(column,t,-1,-2,0);
        return t;
    }
    private void updateMesh(JSONObject s){
        if(meshStatus==null||meshTraffic==null)return;
        String line=s.optString("mesh_status")+"  ·  可用节点 "+s.optInt("mesh_peers");
        String usage="本次传输   ↑ "+size(s.optLong("mesh_up"))+"    ↓ "+size(s.optLong("mesh_down"));
        if(!line.contentEquals(meshStatus.getText()))meshStatus.setText(line);
        if(!usage.contentEquals(meshTraffic.getText()))meshTraffic.setText(usage);
    }
    private void publicMesh(JSONObject s){
        toggle(s,"mesh_enabled","公共 P2P 加速","自动发现公网节点，无需配对");
        LinearLayout card=a.row(),column=a.box(true);
        a.put(card,column,0,-2,1);
        meshStatus=metric(column,15,meshEnabled?a.blue:a.dim,true);
        meshTraffic=metric(column,13,a.dim,false);
        updateMesh(s);
        note("交换音源测速与成功率汇总，帮助在线播放和下载选源。仅收发经校验的公有领域和 CC0 录音。其他节点可见你的 IP 和文件标识。");
        note("上传上限 512 KiB/s。仅限前台 Wi-Fi 或有线网络，省电模式下暂停。");
    }
    void show(JSONObject s){
        previous=contentKey(s);
        enabled=s.optBoolean("enabled");
        meshEnabled=s.optBoolean("mesh_enabled");
        boolean active=s.optBoolean("active");
        publicMesh(s);
        toggle(s,"enabled","私人设备互联",!enabled?"配对后共享指定文件":active?s.optString("address"):s.optString("blocked"));
        if(!enabled)note("双方确认配对后，可分别开启上传和接收。公共节点无法获取你的本地文件、私人歌单或账号。");
        if(enabled){
            note(s.optString("status"));
            a.tile("本机名称",s.optString("name"),"修改",()->edit("设备名称","rename",s.optString("name"),"Rust Music"));
            int ttl=s.optInt("pairing");
            a.tile("设备配对",ttl>0?"可发现 · 剩余 "+ttl+" 秒":"在两台设备上同时开启",ttl>0?"关闭":"开始",()->act("pairing","on",ttl==0));
            JSONObject p=s.optJSONObject("pending");
            if(p!=null){
                a.head("配对请求  ·  "+p.optString("name"));
                a.put(a.body,a.label(p.optString("code"),25,a.blue,true),-1,48,0);
                note("核对两端的每一组验证码。还剩 "+p.optInt("left")+" 秒。");
                LinearLayout line=a.row();
                if(p.optBoolean("approved"))a.put(line,a.label("等待对方确认",14,a.dim,false),0,-2,1);
                else a.put(line,a.button("一致，确认配对",true,()->act("approve","id",p.optString("code"),"on",true)),0,44,1);
                a.put(line,a.button("拒绝",false,()->act("approve","id",p.optString("code"),"on",false)),72,44,0);
            }else if(ttl>0){
                JSONArray nearby=rows(s,"nearby");
                for(int i=0;i<nearby.length();i++){
                    JSONObject d=nearby.optJSONObject(i);
                    a.tile(d.optString("name"),d.optString("addr"),"配对",()->act("pair","id",d.optString("addr")));
                }
                a.tile("手动连接","输入对方的 IPv4 地址与端口","输入",()->edit("按地址配对","pair","","192.168.1.20:49156"));
            }
            a.head("传输权限");
            toggle(s,"wan","允许跨网直连","仅连接可信 IPv4，仍需双方确认");
            toggle(s,"download","接收与播放","仅接收已配对设备授权的音乐");
            toggle(s,"upload","授权文件上传","仅提供下方主动添加的原始文件");
            toggle(s,"wifi","仅限 Wi-Fi","Wi-Fi 或有线网络可用时连接");
            toggle(s,"save_power","低电量模式暂停","离开前台时也会暂停互联");
        }
        JSONArray peers=rows(s,"peers");
        if(enabled||peers.length()>0){
            a.head("已配对  ·  "+peers.length());
            if(active&&peers.length()>0){
                if(s.optBoolean("refreshing"))note("正在刷新曲库…");
                else a.tile("同步曲库","获取对方授权的共享列表","刷新",()->act("refresh"));
            }
            for(int i=0;i<peers.length();i++){
                JSONObject p=peers.optJSONObject(i);
                String name=p.optString("name");
                String status=p.optBoolean("paused")?"已暂停":p.optBoolean("online")?"在线":"离线";
                a.tile(name+" · "+status,p.optString("addr")+"   ↑ "+size(p.optLong("up"))+"  ↓ "+size(p.optLong("down")),"管理",()->manage(p));
            }
        }
        JSONArray shared=rows(s,"shared");
        if(enabled&&s.optBoolean("upload")){
            a.head("我的共享");
            a.tile("添加授权音乐","MP3、FLAC、WAV、M4A · 160 MiB 以内",importing?"添加中":"选择",this::choose);
        }else if(shared.length()>0)a.head("我的共享 · 已暂停");
        for(int i=0;i<shared.length();i++){
            JSONObject song=shared.optJSONObject(i);
            a.tile(song.optString("title"),size(song.optLong("size")),"停止共享",()->confirm("停止共享？","仅删除共享副本，原文件保持不变。",()->act("unshare","id",song.optString("id"))));
        }
        JSONArray tracks=rows(s,"tracks");
        if((enabled&&s.optBoolean("download"))||tracks.length()>0){
            a.head("共享曲库  ·  "+tracks.length());
            if(tracks.length()==0)note("请在另一台已配对设备上添加授权文件，再刷新曲库。");
        }
        JSONObject prog=s.optJSONObject("progress");
        if(prog==null&&s.optInt("partials")>0)a.tile("未完成的下载 · "+s.optInt("partials"),"已预留 "+size(s.optLong("reserved")),"清理",()->confirm("清理未完成的下载？","已完成的离线副本不受影响。",()->act("clear_partial")));
        if(prog!=null){
            note(prog.optInt("workers")+" 个节点  ·  "+prog.optInt("pieces")+" / "+prog.optInt("blocks")+" 块  ·  已续传 "+size(prog.optLong("resumed")));
            long done=prog.optLong("done"),total=prog.optLong("total");
            a.tile("正在接收  "+(done*100/Math.max(total,1))+"%",size(done)+" / "+size(total),"暂停",()->act("cancel"));
        }
        for(int i=0;i<Math.min(visible,tracks.length());i++){
            JSONObject song=tracks.optJSONObject(i);
            String id=song.optString("id");
            boolean saved=song.optBoolean("saved");
            LinearLayout row=a.row();
            LinearLayout label=a.pair(song.optString("name"),song.optString("ext").toUpperCase(Locale.ROOT)+" · "+size(song.optLong("size"))+" · "+(saved?"已离线":song.optInt("peers")+" 个节点"));
            Runnable play=()->Playback.send(a,"peer_play","peer://"+id,0);
            label.setOnClickListener(v->play.run());
            a.put(row,label,0,-2,1);
            a.put(row,a.button("播放",true,play),56,42,0);
            if(saved)a.put(row,a.button("删除",false,()->confirm("删除离线副本？","不影响来源设备的文件。",()->act("delete","id",id))),56,42,0);
            else if(prog==null)a.put(row,a.button(song.optBoolean("partial")?"续传":"保存",false,()->act("save","id",id)),56,42,0);
        }
        if(visible<tracks.length())a.put(a.body,a.button("查看更多",false,()->{visible+=24;repaint(call("peer"));}),-1,46,0);
        limits(s);
    }
    private void choose(){
        if(importing)return;
        new AlertDialog.Builder(a).setTitle("确认分享权限")
            .setMessage("请仅选择你有权分享的音频。所有已配对设备可以获取原始文件，包括文件内的标签和封面。")
            .setNegativeButton("取消",null).setPositiveButton("我有权分享，选择文件",(d,w)->{
                Intent pick=new Intent(Intent.ACTION_OPEN_DOCUMENT).addCategory(Intent.CATEGORY_OPENABLE).setType("audio/*");
                try{a.startActivityForResult(pick,CHOOSE);}catch(ActivityNotFoundException e){a.toast("没有可用的文件选择器");}
            }).show();
    }
    void importFile(Uri uri){
        if(uri==null||!"content".equals(uri.getScheme())||importing)return;
        importing=true;
        io.execute(()->{
            String message=stage(uri);
            a.runOnUiThread(()->{importing=false;if(!a.isDestroyed()){a.toast(message);repaint(call("peer"));}});
        });
    }
    private String stage(Uri uri){
        File temp=null;
        try{
            ContentResolver resolver=a.getContentResolver();
            String name="音频";
            try(Cursor c=resolver.query(uri,new String[]{OpenableColumns.DISPLAY_NAME},null,null,null)){
                if(c!=null&&c.moveToFirst()&&!c.isNull(0))name=c.getString(0);
            }
            int dot=name.lastIndexOf('.');
            if(dot>0)name=name.substring(0,dot);
            temp=File.createTempFile("peer-audio-",".tmp",a.getCacheDir());
            try(InputStream in=resolver.openInputStream(uri);OutputStream out=new FileOutputStream(temp)){
                if(in==null)return "无法打开音频";
                byte[] buf=new byte[65536];
                int n,total=0;
                while((n=in.read(buf))!=-1){
                    total+=n;
                    if(total>160*1024*1024)return "仅支持 160 MiB 以内的文件";
                    out.write(buf,0,n);
                }
            }
            return call("peer",obj("action","share","path",temp.getAbsolutePath(),"title",name,"authorized",true)).optString("error","已加入共享列表");
        }catch(Exception e){return "文件不可用或存储空间不足";}
        finally{if(temp!=null)temp.delete();}
    }
}
