using System;
using SpacetimeDB;

public static partial class Module
{
    [Table(Accessor = "Receipt", Public = true)]
    public partial struct Receipt
    {
        [PrimaryKey, AutoInc] public ulong Id;
        public string Body;
        public Identity Sender;
    }

    [Table(Accessor = "Outgoing", Public = true, Outbox = typeof(Receiver.Reducers.Receive))]
    public partial struct Outgoing
    {
        [PrimaryKey, AutoInc] public ulong Id;
        [Target] public Receiver.Identity Target;
        [Param("body")] public string Body;
        [Param("reject")] public bool Reject;
    }

    [Table(Accessor = "DeliveryResult", Public = true)]
    public partial struct DeliveryResult
    {
        [PrimaryKey, AutoInc] public ulong Id;
        public string Body;
        public bool Succeeded;
    }

    [Reducer]
    public static void Receive(ReducerContext ctx, string body, bool reject)
    {
        ctx.Db.Receipt.Insert(new Receipt { Body = body, Sender = ctx.Sender });
        if (reject) throw new Exception("receiver rejected");
    }

    [Reducer]
    public static void SendMessage(ReducerContext ctx, Receiver.Identity target, string body, bool reject, bool abort)
    {
        ctx.Db.Outgoing.Insert(new Outgoing { Target = target, Body = body, Reject = reject });
        if (abort) throw new Exception("sender rejected");
    }

    [Reducer, OnResult(typeof(Outgoing))]
    public static void OnDelivery(ReducerContext ctx, Outgoing row, Result<Unit, string> result)
    {
        ctx.Db.DeliveryResult.Insert(new DeliveryResult { Body = row.Body, Succeeded = result is Result<Unit, string>.OkR });
    }
}
