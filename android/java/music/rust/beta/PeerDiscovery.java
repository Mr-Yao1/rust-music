package music.rust.beta;

import android.content.Context;
import android.net.nsd.NsdManager;
import android.net.nsd.NsdServiceInfo;
import android.os.Handler;
import android.os.Looper;
import java.net.Inet4Address;
import java.util.ArrayDeque;
import java.util.HashSet;
import java.util.UUID;
import static music.rust.beta.Core.*;

// Keep public hints and private pairing in different NSD instances and Rust operations.
@SuppressWarnings("deprecation")
final class PeerDiscovery {
    private final boolean mesh;
    private static final int PUBLIC_PORT=49157;
    private final NsdManager nsd;
    private final Handler main=new Handler(Looper.getMainLooper());
    private final ArrayDeque<NsdServiceInfo> queue=new ArrayDeque<>();
    private final HashSet<String> seen=new HashSet<>();
    private boolean live, registered, browsing, resolving;
    private int busyRetries;
    private String mine;
    private final Runnable onError;
    static PeerDiscovery publicSession(Context ctx,Runnable error){
        String label="RMP-"+UUID.randomUUID().toString().replace("-","").substring(0,16);
        return new PeerDiscovery(ctx,label,PUBLIC_PORT,true,error);
    }
    PeerDiscovery(Context ctx,String name,int port,Runnable error){
        this(ctx,name,port,false,error);
    }
    private PeerDiscovery(Context ctx,String name,int port,boolean forMesh,Runnable error){
        mesh=forMesh;
        String type=mesh?"_rmpub1._tcp.":"_rustmusic._tcp.";
        mine=name;
        NsdManager manager;
        try{manager=ctx.getSystemService(NsdManager.class);}
        catch(RuntimeException unavailable){manager=null;}
        nsd=manager;
        onError=error;
        live=true;
        if(nsd==null){failed();return;}
        NsdServiceInfo info=new NsdServiceInfo();
        info.setServiceName(mine);info.setServiceType(type);info.setPort(port);
        try{nsd.registerService(info,NsdManager.PROTOCOL_DNS_SD,registration);registered=true;}
        catch(RuntimeException e){failed();}
        try{nsd.discoverServices(type,NsdManager.PROTOCOL_DNS_SD,browser);browsing=true;}
        catch(RuntimeException e){failed();}
    }
    void stop(){
        live=false;queue.clear();seen.clear();
        if(browsing)try{nsd.stopServiceDiscovery(browser);}catch(RuntimeException ignored){}
        if(registered)try{nsd.unregisterService(registration);}catch(RuntimeException ignored){}
        registered=false;browsing=false;
    }
    private void failed(){main.post(()->{if(live)onError.run();});}
    private final NsdManager.RegistrationListener registration=new NsdManager.RegistrationListener(){
        public void onRegistrationFailed(NsdServiceInfo i,int code){failed();}
        public void onServiceRegistered(NsdServiceInfo i){main.post(()->{if(live)mine=i.getServiceName();else stop();});}
        public void onUnregistrationFailed(NsdServiceInfo i,int code){}
        public void onServiceUnregistered(NsdServiceInfo i){}
    };
    private final NsdManager.DiscoveryListener browser=new NsdManager.DiscoveryListener(){
        public void onStartDiscoveryFailed(String type,int code){failed();}
        public void onStopDiscoveryFailed(String type,int code){}
        public void onDiscoveryStarted(String type){}
        public void onDiscoveryStopped(String type){}
        public void onServiceLost(NsdServiceInfo i){main.post(()->seen.remove(i.getServiceName()));}
        public void onServiceFound(NsdServiceInfo i){
            main.post(()->{
                if(!live||queue.size()>=32||seen.size()>=32||mine.equals(i.getServiceName())||!seen.add(i.getServiceName()))return;
                queue.add(i);next();
            });
        }
    };
    private void next(){
        if(!live||resolving||queue.isEmpty())return;
        NsdServiceInfo info=queue.remove();
        resolving=true;
        try{
            nsd.resolveService(info,new NsdManager.ResolveListener(){
                public void onResolveFailed(NsdServiceInfo i,int code){
                    main.post(()->{
                        if(!live)return;
                        // Older Android versions can resolve only one service across both browsers.
                        if(code==NsdManager.FAILURE_ALREADY_ACTIVE&&busyRetries<3&&seen.contains(info.getServiceName())&&queue.size()<32){
                            busyRetries++;
                            queue.addFirst(info);
                            main.postDelayed(()->{resolving=false;next();},300L*busyRetries);
                        }else{
                            busyRetries=0;
                            resolving=false;
                            seen.remove(info.getServiceName());
                            next();
                        }
                    });
                }
                public void onServiceResolved(NsdServiceInfo i){
                    main.post(()->{
                        resolving=false;
                        if(!live)return;
                        busyRetries=0;
                        if(!mine.equals(i.getServiceName())&&seen.contains(i.getServiceName())&&i.getHost() instanceof Inet4Address) {
                            String endpoint=i.getHost().getHostAddress()+":"+i.getPort();
                            if(mesh){
                                if(i.getPort()==PUBLIC_PORT)call("peer",obj("action","mesh_found","id",endpoint));
                            }else{
                                call("peer",obj("action","found","name",i.getServiceName(),"id",endpoint));
                            }
                        }
                        next();
                    });
                }
            });
        }catch(RuntimeException e){resolving=false;next();}
    }
}
