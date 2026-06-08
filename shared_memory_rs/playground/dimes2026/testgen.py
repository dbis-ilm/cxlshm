#import argparse
import sys


import numpy as np
import matplotlib.pyplot as plt
import seaborn as sns



def calc_hash(val:int):
    INITIAL_STATE = 0xcbf2_9ce4_8422_2325;
    PRIME = 0x0100_0000_01b3;
    
    bs=val.to_bytes(8,'little')
    h=INITIAL_STATE;
    for b in bs:
        h ^= int(b)
        h = (h * PRIME)&0xffffffff_ffffffff
    return h



def gen_distribution(size,htsize,conflicts,skew):
    ht=[ [] for x in range(htsize)]
    ma=0
    v=0
    while(ma<conflicts) or (ma>=conflicts and v<size):
        h=calc_hash(v)%htsize
        ht[h].append(v)
        ma=max(ma,len(ht[h]))
        v+=1
        if v%1000==0:
            print("@",v,"max:",ma)

    ht.sort(key=lambda x: len(x),reverse=True)
    return ht



def main(argv):

    #print("hash(1)=",calc_hash(1))
    #print("hash(10)=",calc_hash(10))
    size=1000
    pool=512
    htsize=512
    filename="out"

    candidates=gen_distribution(size,htsize,20,0)
    print("len(candidates)",len(candidates))
    #i=0
    #for c in candidates:
    #    print(i,len(c))
    #    i+=1
    print("candidates[0]",candidates[0])
    #print("candidates",candidates[1])
    print("candidates[-1]",candidates[-1])

    print("Args:")
    print("--size=  Total number of rows. Default",size)
    print("--poolsize=  Total number of values (00..poolsize-1). Default",pool)
    print("--htsize=  Size of hashtable (number of buckets). Default",htsize)

    for arg in argv[1:]:
        if arg.startswith("--size="):
            size=int(arg.split("=")[1])
        elif arg.startswith("--poolsize="):
            pool=int(arg.split("=")[1])
        elif arg.startswith("--htsize="):
            htsize=int(arg.split("=")[1])
        elif arg.startswith("--filename="):
            filename=arg.split("=")[1]
        else:
            print("Error unkown arg",arg)
    
    p=np.arange(0,pool-1)
    s=p
    while len(s)<size: #TODO add skew
        s=np.concat([s,p])
    s=s[0:size]
        
    np.random.shuffle(s)
    #s=np.random.uniform(0,0xffffffff,size).round().astype('int64')
    


    m={}
    conflics=0
    for x in s:
        h=calc_hash(int(x)) % htsize
        if h in m:
            m[h].append(x)
            conflics+=1
        else:
            m[h]=[x]
    
    mi=0 if len(m)<htsize else size
    ma=0
    for v in m.values():
        l=len(v)
        mi=min(mi,l)
        ma=max(ma,l)

    print(" htusage:",len(m), "of",htsize)
    print("conflics:",conflics)
    print("     min:",mi)
    print("     max:",ma)
    
    if not "." in filename:
        filename=filename+".dat"
    with open("values_"+filename,'w') as f:
        for v in s:
            f.write(str(v)+"\n");
    
    with open("frequency_"+filename,'w') as f:
        f.write("value, count\n")
        for k,v in m.items():
            f.write(str(k)+", "+ str(len(v))+"\n");

    plt.bar(m.keys(), [len(x) for x in m.values()], label='sample count')
    #plt.semilogy()
    plt.grid(alpha=0.4)
    plt.legend()
    plt.show()
    


if __name__ == "__main__":
    main(sys.argv)
