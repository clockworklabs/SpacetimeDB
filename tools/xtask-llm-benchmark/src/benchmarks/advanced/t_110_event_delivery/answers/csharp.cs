using SpacetimeDB;

public static partial class Module
{
    [Table(Accessor = "Notice", Public = true, Event = true)]
    public partial struct Notice
    {
        public string Message;
    }

    [Reducer]
    public static void Emit(ReducerContext ctx, string message, bool abort)
    {
        ctx.Db.Notice.Insert(new Notice { Message = message });
        if (abort) throw new System.Exception("cancelled");
    }
}
