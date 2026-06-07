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




def main(argv):
    size=1000
    pool=512
    htsize=512
    filename="out"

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
    while len(s)<size:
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

    print("htusage:",len(m), "of",htsize)
    print("conflics",conflics)
    
    if not "." in filename:
        filename=filename+".dat"
    with open(filename,'w') as f:
        for v in s:
            f.write(str(v)+"\n");
    

    #plt.bar(m.keys(), [len(x) for x in m.values()], label='sample count')
    #plt.semilogy()
    #plt.grid(alpha=0.4)
    #plt.legend()
    #plt.show()
    


if __name__ == "__main__":
    main(sys.argv)
