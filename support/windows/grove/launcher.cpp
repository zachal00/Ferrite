// MPL 2.0. Windows isolation boundary for the Ferrite desktop shell.
// The broker never accepts a target path, arbitrary command line or IPC request.
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <userenv.h>
#include <sddl.h>
#include <objbase.h>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <stdexcept>
#include <system_error>
#include <vector>
#include <string>

namespace fs = std::filesystem;
using std::wstring;

static void require(bool ok, const char* step) {
    if (!ok) throw std::system_error((int)GetLastError(), std::system_category(), step);
}
static void check(HRESULT hr, const char* step) {
    if (FAILED(hr)) throw std::system_error((int)hr, std::system_category(), step);
}
struct Handle {
    HANDLE h = nullptr;
    explicit Handle(HANDLE v=nullptr): h(v) {}
    Handle(const Handle&)=delete;
    ~Handle(){ if(h && h!=INVALID_HANDLE_VALUE) CloseHandle(h); }
};
static fs::path self() {
    wchar_t file[32768];
    DWORD n=GetModuleFileNameW(nullptr,file,32768);
    require(n && n<32768,"Locate launcher");
    return fs::path(file);
}
static wstring unique_name(){
    GUID g{}; check(CoCreateGuid(&g),"Generate session ID");
    wchar_t b[40]; StringFromGUID2(g,b,40);
    wstring s=L"Grove";
    for(wchar_t c:wstring(b)) if(iswxdigit(c)) s+=c;
    return s;
}
struct Container {
    wstring name=unique_name();
    PSID sid=nullptr;
    Container(){
        check(CreateAppContainerProfile(name.c_str(),L"Ferrite isolated session",
            L"Temporary browsing session",nullptr,0,&sid),"CreateAppContainerProfile");
    }
    ~Container(){
        if(FAILED(DeleteAppContainerProfile(name.c_str())))
            std::cerr<<"Warning: Windows could not remove the temporary profile.\n";
        FreeSid(sid);
    }
};
static wstring sid_text(PSID sid){
    LPWSTR raw=nullptr; require(ConvertSidToStringSidW(sid,&raw),"Format SID");
    wstring text(raw); LocalFree(raw); return text;
}
static std::vector<BYTE> token_info(HANDLE token,TOKEN_INFORMATION_CLASS field){
    DWORD size=0;GetTokenInformation(token,field,nullptr,0,&size);
    require(size>0,"Token info size");std::vector<BYTE> buf(size);
    require(GetTokenInformation(token,field,buf.data(),size,&size),"Query token");
    return buf;
}
static wstring owner(){
    Handle token;require(OpenProcessToken(GetCurrentProcess(),TOKEN_QUERY,&token.h),"Token");
    auto data=token_info(token.h,TokenUser);
    return sid_text(reinterpret_cast<TOKEN_USER*>(data.data())->User.Sid);
}
static void mkdir_secure(const fs::path& path, const wstring& sid, bool scratch){
    // Only the disposable scratch directory grants the child write access.
    wstring acl=L"D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;"+owner()+L")(A;OICI;";
    acl+=scratch?L"0x1301bf":L"0x1200a9";
    acl+=L";;;"+sid+L")";
    if(scratch) acl+=L"S:(ML;OICI;NW;;;LW)";
    PSECURITY_DESCRIPTOR desc=nullptr;
    require(ConvertStringSecurityDescriptorToSecurityDescriptorW(acl.c_str(),
        SDDL_REVISION_1,&desc,nullptr),"Build folder ACL");
    SECURITY_ATTRIBUTES attr{sizeof(attr),desc,FALSE};
    BOOL ok=CreateDirectoryW(path.c_str(),&attr);
    DWORD code=GetLastError();LocalFree(desc);SetLastError(code);
    require(ok,"Create isolated directory");
}
static void clean_tree(const fs::path& path){
    // Do not recurse through junctions, links or other reparse points.
    auto attr=GetFileAttributesW(path.c_str());
    if(attr==INVALID_FILE_ATTRIBUTES)return;
    if(!(attr&FILE_ATTRIBUTE_DIRECTORY)){ DeleteFileW(path.c_str());return; }
    if(!(attr&FILE_ATTRIBUTE_REPARSE_POINT)){
        for(auto const& child:fs::directory_iterator(path)) clean_tree(child.path());
    }
    if(!RemoveDirectoryW(path.c_str()))std::cerr<<"Could not remove a session directory.\n";
}
struct Session {
    fs::path root;
    Session(const Container& c):root(fs::temp_directory_path()/c.name){
        mkdir_secure(root,sid_text(c.sid),false);
    }
    ~Session(){try{clean_tree(root);}catch(...){std::cerr<<"Session cleanup incomplete.\n";}}
};
static void stage(const fs::path& from,const fs::path& to){
    DWORD attr=GetFileAttributesW(from.c_str());
    if(attr==INVALID_FILE_ATTRIBUTES || (attr&(FILE_ATTRIBUTE_REPARSE_POINT|FILE_ATTRIBUTE_DIRECTORY)))
        throw std::runtime_error("Invalid runtime input");
    // Write new files so that they inherit the session ACL, not the developer tree ACL.
    std::ifstream in(from,std::ios::binary);std::ofstream out(to,std::ios::binary);
    if(!in || !out)throw std::runtime_error("Cannot open runtime input/output");
    out<<in.rdbuf(); out.close();
    if(!out || fs::file_size(to)!=fs::file_size(from))throw std::runtime_error("Runtime copy failed");
}
struct Attributes {
    std::vector<BYTE> backing;
    LPPROC_THREAD_ATTRIBUTE_LIST list=nullptr;
    explicit Attributes(DWORD count){
        SIZE_T n=0;InitializeProcThreadAttributeList(nullptr,count,0,&n);
        backing.resize(n);list=reinterpret_cast<LPPROC_THREAD_ATTRIBUTE_LIST>(backing.data());
        require(InitializeProcThreadAttributeList(list,count,0,&n),"Attribute list");
    }
    void add(DWORD_PTR key,void* data,SIZE_T size){
        require(UpdateProcThreadAttribute(list,0,key,data,size,nullptr,nullptr),"Child policy");
    }
    ~Attributes(){DeleteProcThreadAttributeList(list);}
};

static void restrict_job(HANDLE job){
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION limits{};
    limits.BasicLimitInformation.LimitFlags=JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE|
        JOB_OBJECT_LIMIT_ACTIVE_PROCESS|JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
    limits.BasicLimitInformation.ActiveProcessLimit=1;
    require(SetInformationJobObject(job,JobObjectExtendedLimitInformation,&limits,sizeof(limits)),"Job limits");
}
static void restrict_ui(HANDLE job){
    JOBOBJECT_BASIC_UI_RESTRICTIONS ui{};
    ui.UIRestrictionsClass=JOB_OBJECT_UILIMIT_READCLIPBOARD|JOB_OBJECT_UILIMIT_WRITECLIPBOARD|
        JOB_OBJECT_UILIMIT_SYSTEMPARAMETERS|JOB_OBJECT_UILIMIT_EXITWINDOWS|
        JOB_OBJECT_UILIMIT_DISPLAYSETTINGS;
    require(SetInformationJobObject(job,JobObjectBasicUIRestrictions,&ui,sizeof(ui)),"Job UI limits");
}
static void verify(HANDLE process,HANDLE job,PSID expected){
    BOOL member=FALSE; require(IsProcessInJob(process,job,&member)&&member,"Verify job");
    if(!expected)return;
    Handle token;require(OpenProcessToken(process,TOKEN_QUERY,&token.h),"Open child token");
    auto flags=token_info(token.h,TokenIsAppContainer);
    auto pkg=token_info(token.h,TokenAppContainerSid);
    auto actual=reinterpret_cast<TOKEN_APPCONTAINER_INFORMATION*>(pkg.data())->TokenAppContainer;
    if(!*reinterpret_cast<DWORD*>(flags.data()) || !actual || !EqualSid(actual,expected))
        throw std::runtime_error("AppContainer identity mismatch");
    auto label=token_info(token.h,TokenIntegrityLevel);
    auto integrity=reinterpret_cast<TOKEN_MANDATORY_LABEL*>(label.data())->Label.Sid;
    if(!IsValidSid(integrity) || !*GetSidSubAuthorityCount(integrity) ||
        *GetSidSubAuthority(integrity,*GetSidSubAuthorityCount(integrity)-1)>SECURITY_MANDATORY_LOW_RID)
        throw std::runtime_error("Child integrity level is too high");
}
static std::vector<wchar_t> environment(const fs::path& bin){
    wchar_t windows[MAX_PATH];require(GetWindowsDirectoryW(windows,MAX_PATH)>0,"Windows directory");
    wstring sys(windows),tmp=(bin/L"scratch").wstring();
    std::vector<wchar_t> result;
    std::vector<wstring> vars={
        L"APPDATA="+tmp,L"GROVE_RESTRICTED=1",L"GST_PLUGIN_SYSTEM_PATH_1_0="+bin.wstring(),
        L"GST_REGISTRY_FORK=no",L"LOCALAPPDATA="+tmp,L"PATH="+sys+L"\\System32;"+sys,
        L"RUST_LOG=error",L"SystemRoot="+sys,L"TEMP="+tmp,L"TMP="+tmp,
        L"USERPROFILE="+tmp,L"windir="+sys
    };
    for(const auto& v:vars){result.insert(result.end(),v.begin(),v.end());result.push_back(0);}
    result.push_back(0);return result;
}

static DWORD run(const fs::path& exe, const wstring& args, PSID sid, bool probe){
    Handle job(CreateJobObjectW(nullptr,nullptr));require(job.h!=nullptr,"Create job");
    restrict_job(job.h);
    Attributes attrs(sid?3:2);
    DWORD childPolicy=PROCESS_CREATION_CHILD_PROCESS_RESTRICTED;
    attrs.add(PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY,&childPolicy,sizeof(childPolicy));
    attrs.add(PROC_THREAD_ATTRIBUTE_JOB_LIST,&job.h,sizeof(job.h));
    SECURITY_CAPABILITIES caps{};
    BYTE internet[SECURITY_MAX_SID_SIZE];DWORD n=sizeof(internet);
    SID_AND_ATTRIBUTES cap{internet,SE_GROUP_ENABLED};
    if(sid){
        require(CreateWellKnownSid(WinCapabilityInternetClientSid,nullptr,internet,&n),"Internet capability");
        caps.AppContainerSid=sid;caps.Capabilities=&cap;caps.CapabilityCount=1;
        attrs.add(PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,&caps,sizeof(caps));
    }
    STARTUPINFOEXW si{};si.StartupInfo.cb=sizeof(si);si.lpAttributeList=attrs.list;
    PROCESS_INFORMATION pi{};
    wstring line=L"\""+exe.wstring()+L"\" "+args;
    auto env=environment(exe.parent_path());
    require(CreateProcessW(exe.c_str(),line.data(),nullptr,nullptr,FALSE,
        CREATE_SUSPENDED|EXTENDED_STARTUPINFO_PRESENT|CREATE_UNICODE_ENVIRONMENT|DETACHED_PROCESS,
        env.data(),exe.parent_path().c_str(),&si.StartupInfo,&pi),"Create isolated child");
    Handle process(pi.hProcess),thread(pi.hThread);
    verify(process.h,job.h,sid);
    restrict_ui(job.h);
    require(ResumeThread(thread.h)!=DWORD(-1),"Start child");
    if(WaitForSingleObject(process.h,probe?15000:INFINITE)!=WAIT_OBJECT_0)
        throw std::runtime_error("Child wait timed out");
    DWORD status;require(GetExitCodeProcess(process.h,&status),"Exit code");
    return status;
}

static int probe_child(bool full){
    PROCESS_MITIGATION_CHILD_PROCESS_POLICY policy{};
    if(!GetProcessMitigationPolicy(GetCurrentProcess(),ProcessChildProcessPolicy,&policy,sizeof(policy))||
        !policy.NoChildProcessCreation)return 11;
    if(!full)return 0;
    auto root=self().parent_path();
    if(root.filename().wstring().rfind(L"Grove",0)!=0 || root.filename().wstring().size()!=37)return 15;
    std::ofstream write(root/L"scratch"/L"probe.txt");
    if(!write)return 12;
    write<<"ok";write.close();
    Handle forbidden(CreateFileW((root/L"unexpected.txt").c_str(),GENERIC_WRITE,0,nullptr,
        CREATE_NEW,FILE_ATTRIBUTE_NORMAL,nullptr));
    if(forbidden.h!=INVALID_HANDLE_VALUE || GetLastError()!=ERROR_ACCESS_DENIED)return 13;
    Handle secret(CreateFileW((root/L"private"/L"sentinel").c_str(),GENERIC_READ,0,nullptr,
        OPEN_EXISTING,FILE_ATTRIBUTE_NORMAL,nullptr));
    if(secret.h!=INVALID_HANDLE_VALUE || GetLastError()!=ERROR_ACCESS_DENIED)return 14;
    return 0;
}
int wmain(int argc,wchar_t** argv){
    try{
        wstring arg=argc==2?argv[1]:L"";
        if(arg==L"--probe")return probe_child(true);
        if(arg==L"--probe-job")return probe_child(false);
        if(arg==L"--test-job"){
            DWORD status=run(self(),L"--probe-job",nullptr,true);
            std::cout<<"Job and child-process policy test: "<<status<<"\n";return status;
        }
        if(argc>1 && arg!=L"--test")return 2;
        std::cout<<"Checking the Windows isolation boundary...\n";
        Container container;
        Session session(container);
        auto dir=session.root;
        mkdir_secure(dir/L"scratch",sid_text(container.sid),true);
        mkdir_secure(dir/L"private",L"SY",false);
        { std::ofstream file(dir/L"private"/L"sentinel");file<<"private";if(!file)throw std::runtime_error("Canary unavailable"); }
        stage(self(),dir/L"probe.exe");
        auto checkCode=run(dir/L"probe.exe",L"--probe",container.sid,true);
        if(checkCode!=0)throw std::runtime_error("Isolation probe failed: "+std::to_string(checkCode));
        std::cout<<"AppContainer token, job, child policy and file checks passed.\n";
        if(arg==L"--test")return 0;
        auto repo=self().parent_path().parent_path();
        auto debug=repo/L"target"/L"debug";
        stage(debug/L"servoshell.exe",dir/L"servoshell.exe");
        for(auto const& file:fs::directory_iterator(debug)){
            if(_wcsicmp(file.path().extension().c_str(),L".dll")==0)
                stage(file.path(),dir/file.path().filename());
        }
        auto resources=dir/L"resources"/L"resource_protocol";
        fs::create_directories(resources);
        stage(repo/L"resources"/L"resource_protocol"/L"newtab.css",resources/L"newtab.css");
        stage(repo/L"resources"/L"resource_protocol"/L"roadster.png",resources/L"roadster.png");
        std::cout<<"Starting a temporary Ferrite session. Close the browser to end the session.\n";
        auto code=run(dir/L"servoshell.exe",L"--temporary-storage --config-dir \""+
            (dir/L"scratch").wstring()+L"\" servo:newtab",container.sid,false);
        if(code!=0)std::cerr<<"Isolated browser exited with code "<<code<<"\n";
        return code;
    }catch(const std::exception& e){
        std::cerr<<"Ferrite Sandbox stopped: "<<e.what()<<"\nNo unrestricted fallback was started.\n";
        return 1;
    }
}

