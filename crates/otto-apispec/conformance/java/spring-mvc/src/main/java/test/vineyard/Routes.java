package test.vineyard;

public final class Routes {
  public static final String API = "/api";
  public static final String V1 = API + "/v1";
  public static final String BOTTLES = V1 + "/bottles";
  public static final String BY_ID = "/{bottleId}";

  private Routes() {}
}
