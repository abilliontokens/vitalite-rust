package com.tonic.util.asm;

import com.tonic.vitalite.Main;
import org.objectweb.asm.Type;
import org.objectweb.asm.tree.*;

import java.util.HashSet;
import java.util.Set;

import static org.objectweb.asm.Opcodes.*;

/**
 * This class is responsible for mapping any cert checks. for us to respect.
 */
public class SignerMapper
{
    private static final Set<String> blacklist = new HashSet<>();

    public static boolean shouldIgnore(String className)
    {
        return blacklist.contains(className);
    }

    public static void installBlacklist(String[] classes)
    {
        blacklist.clear();
        if (classes != null)
        {
            for (String c : classes)
            {
                if (c != null)
                {
                    blacklist.add(c);
                }
            }
        }
    }

    public static String[] scanClassBytes(byte[] classBytes)
    {
        Set<String> found = new HashSet<>();
        ClassNode node = ClassNodeUtil.toNode(classBytes);
        for (MethodNode mn : node.methods)
        {
            scan(mn, found);
        }
        return found.toArray(new String[0]);
    }

    public static void map()
    {
        blacklist.add("net.runelite.api.hooks.Callbacks");
        blacklist.add("net.runelite.client.callback.Hooks");
        for(var entry : Main.LIBS.getRunelite().classes.entrySet())
        {
            for (String c : scanClassBytes(entry.getValue()))
            {
                blacklist.add(c);
            }
        }

        for(var entry : Main.LIBS.getGamepack().classes.entrySet())
        {
            for (String c : scanClassBytes(entry.getValue()))
            {
                blacklist.add(c);
            }
        }

        for(var entry : Main.LIBS.getOther().classes.entrySet())
        {
            for (String c : scanClassBytes(entry.getValue()))
            {
                blacklist.add(c);
            }
        }
    }
    private static void scan(MethodNode mn, Set<String> out)
    {
        AbstractInsnNode target;
        for(AbstractInsnNode insn : mn.instructions)
        {
            if(insn.getOpcode() != INVOKEVIRTUAL)
                continue;

            MethodInsnNode min = (MethodInsnNode) insn;
            if(min.owner.equals("java/lang/Class") && min.name.equals("getSigners"))
            {
                target = min.getPrevious().getPrevious();
                if(target instanceof FieldInsnNode)
                {
                    FieldInsnNode fin = (FieldInsnNode) target;
                    String clazz = Type.getType(fin.desc).getClassName();
                    out.add(clazz);
                }
            }
        }
    }
}
